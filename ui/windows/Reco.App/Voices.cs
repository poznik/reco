using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Reco.App;

// Знакомые голоса: послушать собеседника, ответить на вопрос о нём, раздел настроек.
// Макет prototype/ui.

/// <summary>Послушать собеседника: играет его фразу и возвращает проигрыватель туда, где он стоял.</summary>
public sealed partial class Player
{
    /// <summary>Дольше фраза не играет: узнать голос хватает.</summary>
    public const double Most = 8;

    private sealed record Sample(string Who, double To, double Back, bool On);

    private readonly Dictionary<string, int> said = [];
    /// <summary>Кнопки «послушать» на экране, по местам: место перерисовали — прежние кнопки забыты.</summary>
    private readonly Dictionary<string, List<Action>> sayers = [];
    private Sample? saying;

    /// <summary>Чья фраза играет.</summary>
    public string? Saying => saying?.Who;

    /// <summary>Фразы человека, сначала длинные: по ним проще узнать.</summary>
    private List<Line> Samples(string who) => !Card.Sound || Recording || who is "me" or "them" || meeting.Data is not { } m ? []
        : [.. m.Lines.Where(l => l.Who == who).OrderByDescending(l => l.End - l.Start).Take(5)];

    public bool CanSay(string who) => Samples(who).Count > 0;

    /// <summary>Что сейчас прозвучит или звучит: слова и место.</summary>
    public (string Words, string Place) Quote(string who)
    {
        var all = Samples(who);
        var n = said.GetValueOrDefault(who) % Math.Max(1, all.Count);
        return all.Count == 0 ? ("", "") : ($"«{all[n].Text}»", $"{Say.Clock(all[n].Start)}, фраза {n + 1} из {all.Count}");
    }

    public void SayOne(string who)
    {
        if (saying is { } now)
        {
            EndSaying();
            if (now.Who == who)
            {
                return;
            }
        }

        var all = Samples(who);
        if (all.Count == 0)
        {
            return;
        }

        var line = all[said.GetValueOrDefault(who) % all.Count];
        saying = new Sample(who, Math.Min(line.End, line.Start + Most), At, On);
        Api.Log("say", new JsonObject { ["voice"] = who, ["n"] = said.GetValueOrDefault(who), ["seconds"] = Math.Round(saying.To - line.Start, 1) });
        Start(line.Start, true);
        PaintSayers();
    }

    /// <summary>Фраза кончилась: в следующий раз будет другая.</summary>
    private void EndSaying()
    {
        var (_, _, back, on) = saying!;
        DropSaying();
        Start(back, on);
    }

    /// <summary>Человек включил запись сам, возвращаться некуда.</summary>
    private void DropSaying()
    {
        if (saying is { } s)
        {
            said[s.Who] = said.GetValueOrDefault(s.Who) + 1;
            saying = null;
            PaintSayers();
        }
    }

    private void PaintSayers()
    {
        foreach (var paint in sayers.Values.SelectMany(l => l).ToList())
        {
            paint();
        }
    }

    /// <summary>Место с кнопками рисуется заново.</summary>
    public void NewSayers(string place) => sayers[place] = [];

    /// <summary>Вызывается, когда фраза началась или кончилась, и сразу.</summary>
    public void OnSay(string place, Action paint)
    {
        (sayers.TryGetValue(place, out var list) ? list : sayers[place] = []).Add(paint);
        paint();
    }

    /// <summary>Кнопка «послушать». <paramref name="words"/> — со словом, иначе один значок.</summary>
    public Button Sayer(string place, string who, double side = 32, bool words = false)
    {
        var sign = Ui.Icon(Glyph.Play, words ? 14 : side < 24 ? 10 : 16, side < 24 ? "text2" : "text");
        var label = new TextBlock { Text = "Послушать" };
        var button = words ? new Button { Content = Ui.Row(8, sign, label), MinWidth = 136 } : new Button { Style = Ui.Flat, Width = side, Height = side, Content = sign };
        button.Click += (_, _) => Hub.Safely("послушать", () => SayOne(who));
        OnSay(place, () =>
        {
            var on = Saying == who;
            sign.Glyph = on ? Glyph.Stop : Glyph.Play;
            label.Text = on ? "Остановить" : "Послушать";
            button.Named(on ? "Остановить" : "Послушать голос", tip: true).Named($"{(on ? "Остановить" : "Послушать голос")}: {meeting.Data?.Name(who)}");
        });
        return button;
    }

    /// <summary>Имя в дорожке и кнопка слева от него. У «Я» на её месте пусто, чтобы имена стояли ровно.</summary>
    private FrameworkElement Lane(string who)
    {
        var name = meeting.Who(who, pen: who != "me");
        if (!Card.Sound || meeting.Data!.Voices.All(v => !CanSay(v.Id)))
        {
            return name;
        }

        name.VerticalAlignment = VerticalAlignment.Center;
        return Ui.Columns(4, "19 *", CanSay(who) ? Sayer("lanes", who, 19) : null, name);
    }
}

public sealed partial class MeetingView
{
    public string? Person => list.Person;

    /// <summary>Узнавание голосов включено.</summary>
    private static bool Knows => Hub.Settings.Is("know") && Hub.Settings.Is("voices");

    /// <summary>Reco узнал голос, но не уверен: спрашивает один раз.</summary>
    private Border? Like()
    {
        player.NewSayers("head");
        if (!Knows || look == Look.Recording || Data?.Voices.Find(v => v is { Name: null, Like: not null }) is not { } voice)
        {
            return null;
        }

        var name = voice.Like!;
        return Ui.Bar("info", null, $"{voice.Label}: похоже, это {name}",
            player.CanSay(voice.Id) ? player.Sayer("head", voice.Id, words: true) : null,
            Ui.Push("Да", () => Name(voice.Id, name), look: "accent"), Ui.Push("Нет", () => Refuse(voice.Id, name)));
    }

    private void Name(string who, string name)
    {
        var voice = Data!.Voices.Find(v => v.Id == who);
        var same = voice?.Name == name;
        Edit("name", same ? "Имя подтверждено, голос запомнен точнее" : $"{Data.Name(who)} теперь {name}", ("who", who), ("name", name));
    }

    private void Refuse(string who, string name) => shell.Try(async () =>
    {
        var id = Id;
        Task Send(bool on) => Api.Ask("refuse", ("id", id), ("who", who), ("name", name), ("on", on));
        await Send(true);
        Changed();
        shell.Toast("Больше не предложу это имя здесь", "Вернуть", () => shell.Try(async () =>
        {
            await Send(false);
            Changed();
        }));
    });

    /// <summary>Сколько ещё встреч подписалось вслед за этой.</summary>
    private static string Others(JsonNode? undo) => undo is JsonObject && undo.List("more").Count() is > 0 and var n
        ? $", и ещё в {Say.Count(n, "другой встрече", "других встречах", "других встречах")}" : "";

    /// <summary>Послушать и прочитать фразу в карточке «Кто это?».</summary>
    private Grid? Listen(string who)
    {
        player.NewSayers("card");
        if (!player.CanSay(who))
        {
            return null;
        }

        var (words, place) = (Ui.Text("", lines: 2), Ui.Text("", 12, "text3"));
        player.OnSay("card", () => (words.Text, place.Text) = player.Quote(who));
        var button = player.Sayer("card", who);
        button.VerticalAlignment = VerticalAlignment.Top;
        return Ui.Columns(8, "auto *", button, Ui.Column(2, words, place));
    }
}

public sealed partial class SettingsPage
{
    private (string Name, double To, long Grace)? heard;

    private void Voices()
    {
        var split = Hub.Settings.Is("voices");
        Add(Note("Назови собеседника один раз, и Reco подпишет его в других встречах. Образцы голосов хранятся только на этом ПК."));
        Add(Setting.Of(Glyph.People, "Разделять собеседников по голосам", "Отдельная модель, добавляет время к расшифровке",
            Ui.Switch("Разделять собеседников по голосам", split, on => Set("voices", on, draw: true)), folds: false));
        var know = new Border();
        Add(know);
        Add(Ui.Head("Знакомые голоса"));
        var people = new Border();
        Add(people);
        Known(people);
        var seen = "";
        live.Add(() =>
        {
            var fetch = Hub.Work?["fetch"];
            var now = $"{fetch?["ids"]?.ToJsonString()} {fetch?["failed"]?.ToJsonString()} {Hub.Settings.Is("know")}";
            if (now != seen)
            {
                seen = now;
                know.Child = Know(split);
            }
        });
        live.Add(Hearing);
    }

    private Setting Know(bool split)
    {
        var on = split && Hub.Settings.Is("know");
        var toggle = Ui.Switch("Узнавать знакомые голоса", on, v => Set("know", v)).With(t => t.IsEnabled = split);
        var model = Api.Call("models")?["people"];
        UIElement? sub = null;
        if (on && !model.Is("ready"))
        {
            var (id, size, fetch) = (model.Str("id"), model.Num("bytes"), Hub.Work?["fetch"]);
            if (fetch.List("ids").Any(i => i.ToString() == id))
            {
                var (said, bar) = (Ui.Text("", 12, "text2", wrap: false), new ProgressBar { Maximum = 100 });
                live.Add(() =>
                {
                    var mine = Hub.Work?["fetch"].List("ids").FirstOrDefault()?.ToString() == id;
                    var part = mine ? Hub.Work?["fetch"].Num("part") ?? 0 : 0;
                    (bar.Value, said.Text) = (part * 100, mine ? $"{part * size / 1e6:0} из {Say.Size(size)}" : "Ждёт очереди");
                });
                sub = Ui.Column(8, said, bar, Ui.Push("Остановить", () => Do("cancel")));
            }
            else
            {
                var failed = fetch?["failed"] is JsonArray { Count: 2 } f && f[0]!.ToString() == id ? Say.Cap(f[1]!.ToString()) + "." : null;
                sub = Ui.Bar(failed is null ? "info" : "err", failed is null ? null : "Модель не скачалась", failed ?? "Чтобы узнавать голоса, нужна ещё одна модель.",
                    Ui.Push($"Скачать {Say.Size(size)}", () => Do("fetch", ("ids", new JsonArray(id))), Glyph.Download));
            }
        }

        return Setting.Of(Glyph.Mic, "Узнавать знакомые голоса", split ? "Уверен — подпишет сам, сомневается — спросит" : "Нужно разделение по голосам", toggle, sub, folds: false);
    }

    private void Known(Border place)
    {
        var now = turn;
        shell.Try(async () =>
        {
            var all = (await Api.Ask("people")).Items().ToList();
            if (now != turn || left)
            {
                return;
            }

            place.Child = all.Count > 0 ? Group(all.Select(p => Familiar(p, place)))
                : Ui.Box(Ui.Columns(16, "auto *", Ui.Icon(Glyph.Person, 18), Ui.Text("Пока никого. Назови собеседника в любой встрече.", color: "text2")), 16);
        });
    }

    private Setting Familiar(JsonNode p, Border place)
    {
        var name = p.Str("name") ?? "";
        var last = DateTime.TryParseExact((p.Str("last") ?? "").PadRight(10)[..10], "yyyy.MM.dd", null, System.Globalization.DateTimeStyles.None, out var at)
            ? $", последняя {(at.Date == DateTime.Today ? "сегодня" : Say.DayMonth(at))}" : "";
        Button? hear = null;
        if (p["sample"] is JsonObject sample)
        {
            hear = Ui.Tool(Glyph.Play, "Послушать голос", () => Hear(name, sample)).Named($"Послушать голос: {name}");
            var sign = hear.Content.As<FontIcon>();
            live.Add(() => sign.Glyph = heard?.Name == name ? Glyph.Stop : Glyph.Play);
        }

        var forget = Ui.Push("Забыть", () => shell.Try(async () =>
        {
            var prints = await Api.Ask("forget_voice", ("name", name));
            Known(place);
            shell.Toast("Голос забыт. Имена в прошлых встречах остались", "Вернуть", () => shell.Try(async () =>
            {
                await Api.Ask("remember_voice", ("prints", prints?.DeepClone()));
                Known(place);
            }));
        })).Named($"Забыть голос: {name}");
        return new Setting(Ui.Icon(Glyph.Person, 18), name, $"{Say.Count((int)p.Num("meetings"), "встреча", "встречи", "встреч")}{last}, {Say.Count((int)p.Num("prints"), "образец", "образца", "образцов")} голоса", Ui.Row(4, hear, forget), card: false) { Folds = false };
    }

    private void Hear(string name, JsonNode sample)
    {
        var again = heard?.Name == name;
        Api.Call("close");
        heard = null;
        if (!again)
        {
            var from = sample.Num("start") / 1000;
            Api.Call("load", ("id", sample.Str("id")), ("at", from));
            Api.Call("play", ("on", true));
            heard = (name, Math.Min(sample.Num("end") / 1000, from + Player.Most), Environment.TickCount64 + 1500);
        }
    }

    private void Hearing()
    {
        if (heard is { } h && Api.Call("deck") is var deck && (deck.Num("at") >= h.To || (!deck.Is("on") && Environment.TickCount64 > h.Grace)))
        {
            Api.Call("close");
            heard = null;
        }
    }
}
