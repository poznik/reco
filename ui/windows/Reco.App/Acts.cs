using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Reco.App;

/// <summary>Кто умеет готовить итоги.</summary>
public static class Services
{
    public static readonly (string Id, string Name, string About, bool Key)[] All =
    [
        ("claude", "Claude, подписка", "По подписке, через установленный Claude Code", false),
        ("codex", "ChatGPT, подписка", "По подписке, через установленный Codex", false),
        ("deepseek", "DeepSeek, по ключу", "Ключ лежит в хранилище учётных данных Windows", true),
        ("anthropic", "Anthropic, по ключу", "Ключ лежит в хранилище учётных данных Windows", true),
        ("openai", "Другой сервис, по ключу", "Любой сервис, совместимый с OpenAI. Ключ лежит в хранилище учётных данных Windows", true),
        ("ollama", "Ollama, на этом ПК", "Текст никуда не отправляется", false),
    ];

    public static string Name(JsonNode? service)
    {
        var via = service.Str("via");
        var name = All.FirstOrDefault(s => s.Id == via).Name ?? via ?? "Не готовить";
        return service.Str("model") is { } model ? $"{name}: {ModelChoice.Title(service, model)}" : name;
    }
}

/// <summary>Действия над одной встречей или выбранными сразу.</summary>
public sealed class Acts(Shell shell, Records list)
{
    private static readonly List<Task> Unfinished = [];

    /// <summary>Просьбы, которые нельзя бросить при закрытии окна.</summary>
    public static Task Finish() => Task.WhenAll([.. Unfinished]);

    /// <summary>Ждёт просьбу и не даёт окну закрыться раньше неё.</summary>
    public static async Task Keep(Task work)
    {
        Unfinished.Add(work);
        try
        {
            await work;
        }
        finally
        {
            Unfinished.Remove(work);
        }
    }

    // ---------- копирование и экспорт ----------

    public void Copy(List<Card> cards) => shell.Try(async () =>
    {
        var ready = cards.Where(c => c.Summary).ToList();
        if (ready.Count == 0)
        {
            shell.Toast("Копировать нечего: итогов ещё нет");
            return;
        }

        var texts = new List<string>();
        foreach (var c in ready)
        {
            texts.Add((await Api.Run("export", ("id", c.Id), ("summary", true), ("transcript", false), ("markdown", true)))!.ToString());
        }

        Shell.Copy(string.Join("\n\n", texts));
        shell.Toast(cards.Count > 1 ? $"Скопированы итоги: {Say.Count(ready.Count, "встреча", "встречи", "встреч")}" : "Итоги скопированы");
    });

    public void Export(List<Card> cards) => shell.Try(async () =>
    {
        var summary = new CheckBox { Content = "Итоги", IsChecked = true };
        var text = new CheckBox { Content = "Расшифровка", IsChecked = true };
        var sound = new CheckBox { Content = "Звук, две дорожки", IsEnabled = cards.Any(c => c.Sound) };
        var kind = Ui.Pick("Формат текста", [("md", "Markdown (.md)"), ("txt", "Обычный текст (.txt)")], "md", _ => { });
        kind.Header = "Формат текста";
        kind.HorizontalAlignment = HorizontalAlignment.Stretch;
        if (!await shell.Dialog($"Экспорт: {Say.Count(cards.Count, "встреча", "встречи", "встреч")}", Ui.Column(8, summary, text, sound, kind), "Сохранить"))
        {
            return;
        }

        var (withSummary, withText, withSound, md) = (summary.IsChecked == true, text.IsChecked == true, sound.IsChecked == true, kind.SelectedIndex == 0);
        var to = Native.Downloads();
        var root = Api.Call("root")!.ToString();
        var n = 0;
        foreach (var c in cards)
        {
            var name = Clean($"{c.Id} {c.Title}");
            if (withSummary || withText)
            {
                var words = (await Api.Run("export", ("id", c.Id), ("summary", withSummary), ("transcript", withText), ("markdown", md)))!.ToString();
                await File.WriteAllTextAsync(Free(to, name, md ? ".md" : ".txt"), words);
                n++;
            }

            foreach (var (file, said) in new[] { ("mic.opus", "микрофон"), ("call.opus", "звонок") })
            {
                var from = Path.Combine(root, c.Id, file);
                if (withSound && File.Exists(from))
                {
                    var target = Free(to, $"{name} {said}", ".opus");
                    await Task.Run(() => File.Copy(from, target));
                    n++;
                }
            }
        }

        Api.Log("exported", new JsonObject { ["meetings"] = cards.Count, ["files"] = n, ["sound"] = withSound });
        if (n == 0)
        {
            shell.Toast("Сохранять нечего: ничего не отмечено");
            return;
        }

        shell.Toast($"{Say.Count(n, "файл сохранён", "файла сохранено", "файлов сохранено")} в «Загрузки»", "Открыть папку", () => shell.Try(() => Api.Run("show", ("path", to))));
    });

    private static string Clean(string name)
    {
        var bad = Path.GetInvalidFileNameChars();
        var good = new string([.. name.Select(c => bad.Contains(c) ? '_' : c)]).Trim();
        return good.Length > 110 ? good[..110].Trim() : good;
    }

    private static string Free(string folder, string name, string end)
    {
        var path = Path.Combine(folder, name + end);
        for (var i = 2; File.Exists(path); i++)
        {
            path = Path.Combine(folder, $"{name} ({i}){end}");
        }

        return path;
    }

    // ---------- повтор ----------

    public void Retry(List<Card> cards) => shell.Try(async () =>
    {
        var models = (await Api.Run("models")).List("text").Where(m => m.Is("ready")).ToList();
        var services = new[] { Hub.Settings?["summary"], Hub.Settings?["summary_backup"] }.Where(s => s is not null).ToList();
        var minutes = Math.Max(1, cards.Sum(c => c.Minutes) / 15);
        var noSound = cards.Any(c => !c.Sound);
        var canSum = services.Count > 0 && cards.All(c => c.Text);
        var canText = !noSound && models.Count > 0;
        RadioButton Option(string title, string about, bool can, bool on) => new()
        {
            Content = Ui.Column(0, Ui.Text(title, bold: true), Ui.Text(about, color: "text2")), IsEnabled = can, IsChecked = on, GroupName = "stage",
        };
        var sum = Option("Итоги", services.Count == 0 ? "Сначала выбери в настройках, кто готовит итоги" : cards.All(c => c.Text) ? "Расшифровка останется прежней" : "Расшифровки ещё нет", canSum, canSum);
        var text = Option("Расшифровка, голоса и итоги", noSound ? "Звука уже нет, расшифровать заново нельзя" : models.Count == 0 ? "Сначала скачай модель в настройках" : $"Около {minutes} мин. Имена собеседников нужно будет проверить", canText, !canSum && canText);
        var model = new ComboBox { Header = "Модель", HorizontalAlignment = HorizontalAlignment.Stretch };
        void Fill()
        {
            model.Items.Clear();
            var names = sum.IsChecked == true ? services.Select(Services.Name) : models.Select(m => m.Str("name")!);
            foreach (var name in names)
            {
                model.Items.Add(name);
            }

            model.SelectedIndex = sum.IsChecked == true ? 0 : Math.Max(0, models.FindIndex(m => m.Str("id") == Hub.Settings.Str("model")));
        }

        sum.Checked += (_, _) => Hub.Safely("повтор", Fill);
        text.Checked += (_, _) => Hub.Safely("повтор", Fill);
        Fill();
        var body = Ui.Column(12, sum, text, model, Ui.Text("Прежний вариант заменится, когда новый будет готов.", 12, "text2"));
        body.Width = 380;
        var title = "Повторить этап" + (cards.Count > 1 ? $": {Say.Count(cards.Count, "встреча", "встречи", "встреч")}" : "");
        if (!canSum && !canText)
        {
            await shell.Dialog(title, body, "Понятно", "Закрыть");
            return;
        }

        if (!await shell.Dialog(title, body, "Повторить") || model.SelectedIndex < 0)
        {
            return;
        }

        var with = sum.IsChecked == true ? new JsonObject { ["summary"] = services[model.SelectedIndex]!.DeepClone() } : new JsonObject { ["model"] = models[model.SelectedIndex].Str("id") };
        Repeat(cards, sum.IsChecked == true ? "summary" : "text", with);
        list.Unpick();
    });

    public void Repeat(List<Card> cards, string stage, JsonObject with) => shell.Try(async () =>
    {
        await Api.Ask("retry", ("ids", Ids(cards.Select(c => c.Id))), ("stage", stage), ("with", with));
        shell.Toast(stage == "text" ? "Расшифрую заново, прежний вариант пока на месте" : "Итоги готовятся заново");
        await Hub.Refresh();
        list.Again();
    });

    private static JsonArray Ids(IEnumerable<string> ids) => [.. ids.Select(i => (JsonNode)i)];

    // ---------- удаление ----------

    /// <summary>Встреча уходит в корзину, когда исчезло сообщение: до этого её можно вернуть.</summary>
    public void Trash(List<Card> cards)
    {
        var ids = cards.Where(c => !c.Recording).Select(c => c.Id).ToList();
        if (ids.Count == 0)
        {
            shell.Toast("Эта встреча ещё записывается");
            return;
        }

        list.Hide(ids, true);
        shell.Toast(ids.Count > 1 ? $"В корзине Windows: {Say.Count(ids.Count, "встреча", "встречи", "встреч")}" : "Встреча в корзине Windows", "Вернуть", () => list.Hide(ids, false), () =>
        {
            var work = Keep(Api.Ask("trash", ("ids", Ids(ids))));
            shell.Try(async () =>
            {
                try
                {
                    await work;
                }
                catch (RecoException)
                {
                    list.Hide(ids, false);
                    throw;
                }
            });
        });
    }

    // ---------- идущая запись ----------

    public void StopCall(string folder) => shell.Try(async () =>
    {
        if (Status.Call(folder) is { } call)
        {
            await Api.Ask("stop", ("id", (int)call.Num("id")));
            shell.Toast(Hub.Processing ? "Запись закрыта, началась расшифровка" : "Запись закрыта");
            await Hub.Refresh();
        }
    });

    public void Discard(string folder) => shell.Try(async () =>
    {
        if (Status.Call(folder) is not { } call)
        {
            return;
        }

        var text = Ui.Text($"Запись остановится, {Say.Clock(call.Num("seconds"))} звука удалится сразу. Вернуть её будет нельзя.");
        if (await shell.Dialog("Не сохранять эту встречу?", text, "Удалить запись", "Продолжить запись", danger: true))
        {
            await Api.Ask("discard", ("id", (int)call.Num("id")));
            shell.Toast("Встреча не сохранена");
            await Hub.Refresh();
        }
    });
}
