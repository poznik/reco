using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Reco.App;

/// <summary>Модель и уровень рассуждений из списка самого сервиса.</summary>
public sealed class ModelChoice
{
    /// <summary>Полученные списки. Живут, пока открыто окно: в следующий раз сервис спросим заново.</summary>
    private static readonly Dictionary<string, JsonNode> Known = [];

    private static readonly (string Id, string Name)[] Levels =
    [
        ("none", "Без рассуждений"), ("on", "С рассуждениями"), ("minimal", "Минимальный"), ("low", "Низкий"), ("medium", "Средний"),
        ("high", "Высокий"), ("xhigh", "Очень высокий"), ("max", "Максимальный"), ("ultra", "Ультра"),
    ];

    private readonly Shell shell;
    private readonly string key, role;
    private readonly Action changed;
    private readonly Func<bool> here;
    private readonly Border models = new(), levels = new(), trouble = new();
    /// <summary>Номер последнего вопроса: ответ на прежний опоздал.</summary>
    private int asked;

    /// <param name="role">Чья это модель: имена полей для чтения с экрана.</param>
    /// <param name="changed">Человек выбрал другое.</param>
    /// <param name="here">Раздел ещё на экране: после закрытия окна строить список нельзя.</param>
    public ModelChoice(Shell shell, string key, string role, Action changed, Func<bool> here)
    {
        (this.shell, this.key, this.role, this.changed, this.here) = (shell, key, role, changed, here);
        Address = Now.Str("via") == "openai" ? Labelled("Адрес", Field("адрес", "url", "https://api.openai.com/v1", Reload)) : null;
        View = Ui.Column(18, models, levels, trouble);
        Load();
    }

    public StackPanel View { get; }

    /// <summary>Адрес сервиса, если его задаёт человек.</summary>
    public StackPanel? Address { get; }

    private JsonNode? Now => Hub.Settings?[key];

    private static string Place(JsonNode? service) => $"{service.Str("via")} {service.Str("url")}";

    /// <summary>Название модели для человека, пока список известен.</summary>
    public static string Title(JsonNode? service, string model) => Known.GetValueOrDefault(Place(service)).List("models").FirstOrDefault(m => m.Str("id") == model).Str("name") ?? model;

    private static string Level(string id) => Levels.FirstOrDefault(l => l.Id == id).Name ?? id;

    /// <summary>Спрашивает сервис заново: появился ключ или другой адрес.</summary>
    public void Reload()
    {
        Known.Remove(Place(Now));
        Load();
    }

    private void Load()
    {
        var (turn, service) = (++asked, Now);
        var place = Place(service);
        trouble.Fill(null);
        if (Known.TryGetValue(place, out var known))
        {
            Fill(known);
            return;
        }

        models.Fill(Labelled("Модель", Wait("Получаю список…")));
        // место под шкалу держим сразу, чтобы карточка не прыгала
        levels.Fill(new Border { Height = 64 });
        shell.Try(async () =>
        {
            JsonNode? all = null;
            var why = "";
            try
            {
                all = await Api.Ask("summary_models", ("via", service.Str("via")), ("url", service.Str("url")));
                Known[place] = all!;
            }
            catch (RecoException e)
            {
                why = e.Message;
            }

            if (turn != asked || !here())
            {
                return;
            }

            Fill(all);
            if (all is null)
            {
                trouble.Fill(Ui.Bar("warn", "Список моделей не получен", Say.Cap(why) + ".", Ui.Push("Повторить", Reload)));
            }
        });
    }

    private static StackPanel Labelled(string head, FrameworkElement field)
    {
        ServiceTile.Wide(field);
        return Ui.Column(6, Ui.Text(head), field);
    }

    private static ComboBox Wait(string text)
    {
        var box = new ComboBox { IsEnabled = false };
        box.Items.Add(text);
        box.SelectedIndex = 0;
        return box;
    }

    /// <param name="all">Ответ сервиса. Пусто — списка нет, выбранное раньше остаётся.</param>
    private void Fill(JsonNode? all)
    {
        var list = all.List("models").ToList();
        var (now, usual) = (Now.Str("model"), all.Str("default"));
        if (list.Count == 0 && Now.Str("via") == "openai")
        {
            // не каждый совместимый сервис отдаёт список
            models.Fill(Labelled("Модель", Field("модель", "model", "Название модели", () => Think(null))));
            Think(null);
            return;
        }

        var first = Now.Str("via") == "openai" ? "Выбери модель" : usual is null ? "По умолчанию"
            : list.FirstOrDefault(m => m.Str("id") == usual) is { } known ? $"{known.Str("name") ?? usual}, по умолчанию" : $"{usual}, по умолчанию, в списке нет";
        // обычная модель стоит первой и второй раз не повторяется
        var options = list.Where(m => m.Str("id") != usual).Select(m => (m.Str("id")!, m.Str("name") ?? m.Str("id")!)).Prepend(("", first)).ToList();
        now = now == usual ? null : now;
        if (now is not null && options.All(o => o.Item1 != now))
        {
            options.Add((now, all is null ? now : $"{now}, в списке нет"));
        }

        var box = Ui.Pick($"{role}: модель", options, now, id =>
        {
            var model = id.Length > 0 ? id : null;
            var levels = Of(all, model).List("levels").Select(l => l.ToString());
            // у другой модели такого уровня может не быть
            var keep = Now.Str("effort") is { } was && levels.Contains(was) ? was : null;
            Save(() => Think(all), ("model", model), ("effort", keep));
        });
        models.Fill(Labelled("Модель", box));
        Think(all);
    }

    private static JsonNode? Of(JsonNode? all, string? model) => all.List("models").FirstOrDefault(m => m.Str("id") == (model ?? all.Str("default")));

    /// <summary>Уровни рассуждений выбранной модели.</summary>
    private void Think(JsonNode? all)
    {
        var (model, now) = (Of(all, Now.Str("model")), Now.Str("effort"));
        var ids = model.List("levels").Select(l => l.ToString()).ToList();
        if (now is not null && !ids.Contains(now))
        {
            ids.Add(now);
        }

        if (ids.Count == 0)
        {
            levels.Fill(null);
            return;
        }

        var usual = model.Str("level");
        var value = Ui.Text("", color: "text2");
        // чем ответит сервис без выбора, известно не всегда. Тогда к этому можно вернуться
        var clear = Ui.Plain(Ui.Text("Сбросить", 12, "accenttext"), () => Save(() => Think(all), ("effort", null))).Named($"{role}: сбросить уровень рассуждений");
        (clear.Padding, clear.MinHeight, clear.MinWidth) = (new Thickness(4, 0, 4, 0), 0, 0);
        void Say(string? id)
        {
            value.Text = id is null ? "Как решит сервис" : Level(id) + (id == usual ? ", по умолчанию" : "");
            clear.Visibility = usual is null && id is not null ? Visibility.Visible : Visibility.Collapsed;
        }

        Say(now ?? usual);
        var scale = new Scale($"{role}: рассуждения", [.. ids.Select(Level)], ids.IndexOf(now ?? usual ?? ""), n =>
        {
            Say(ids[n]);
            Save(null, ("effort", ids[n]));
        });
        levels.Fill(Ui.Column(4, Ui.Columns(8, "* auto auto", Ui.Text("Рассуждения"), clear, value), scale.View,
            Ui.Columns(0, "* auto", Ui.Text("Быстрее", 12, "text2"), Ui.Text("Глубже", 12, "text2")).With(g => g.Margin = new Thickness(0, -4, 0, 0))));
    }

    private TextBox Field(string head, string part, string hint, Action then)
    {
        var box = new TextBox { Text = Now.Str(part) ?? "", PlaceholderText = hint }.Named($"{role}: {head}");
        box.LostFocus += (_, _) => Hub.Safely("поле", () =>
        {
            var text = box.Text.Trim();
            if (text != (Now.Str(part) ?? ""))
            {
                Save(then, (part, text.Length > 0 ? text : null));
            }
        });
        return box;
    }

    private void Save(Action? then, params (string Part, string? Value)[] parts)
    {
        var service = Now!.DeepClone().AsObject();
        foreach (var (part, value) in parts)
        {
            service[part] = value;
        }

        changed();
        shell.Try(async () =>
        {
            await Hub.Set((key, service));
            if (here())
            {
                then?.Invoke();
            }
        });
    }
}
