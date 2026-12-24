using System.Text.Json.Nodes;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Reco.App;

/// <summary>Правка деления: одна запись становится двумя встречами или две — одной.</summary>
public sealed class Parts(Shell shell, Records list)
{
    /// <summary>Встречу не пишут и не обрабатывают прямо сейчас.</summary>
    public static bool Still(Card c) => c.Look is not (Look.Recording or Look.Working) && c.Again != "text";

    public static bool CanSplit(Card c, Meeting? m) => m is { Lines.Count: > 1 } && Still(c);

    /// <summary>Итоги напишутся заново. Иначе остаются прежние.</summary>
    private static bool Rewrites => Hub.Processing && Hub.WantsSummary;

    // ---------- разделить ----------

    /// <summary><paramref name="line"/> — с какой реплики начнётся вторая встреча. Без неё место предлагает Reco.</summary>
    public void Split(MeetingView view, int? line) => shell.Try(async () =>
    {
        var (card, lines) = (view.Card, view.Data!.Lines);
        var hint = await Hint(card, line);
        var i = Math.Clamp((int)hint.Num("line"), 1, lines.Count - 1);
        var (topic, typed, asked) = (hint.Str("title") ?? "", false, 0);
        TextBlock Small(string text = "") => Ui.Text(text, 12, "text2");
        TextBlock Phrase() => Ui.Text("", color: "text2", lines: 2);
        var (span1, name1, phrase1) = (Small(), Ui.Text("", bold: true, lines: 2), Phrase());
        var (span2, phrase2) = (Small(), Phrase());
        var box = new TextBox { Text = topic, PlaceholderText = "Тема второй встречи" }.Named("Тема второй встречи");
        box.TextChanged += (_, _) => typed = box.Text != topic;
        var clock = Ui.Text("", wrap: false);
        clock.VerticalAlignment = VerticalAlignment.Center;
        // темы из календаря зависят от места, но спрашивать их на каждый щелчок незачем
        var rest = DispatcherQueue.GetForCurrentThread().CreateTimer();
        (rest.Interval, rest.IsRepeating) = (TimeSpan.FromMilliseconds(250), false);
        rest.Tick += (_, _) => shell.Try(async () =>
        {
            var mine = ++asked;
            var fresh = await Hint(card, i);
            if (mine == asked)
            {
                Topics(fresh);
            }
        });
        Button earlier = null!, later = null!;
        void Topics(JsonNode? from)
        {
            name1.Text = from.Str("first") ?? card.Topic;
            if (!typed)
            {
                topic = from.Str("title") ?? "";
                box.Text = topic;
            }
        }

        void Show()
        {
            var at = card.Start.AddSeconds(lines[i].Start);
            string Said(Line l) => $"{view.Data.Name(l.Who)}: «{l.Text}»";
            span1.Text = Span(card.Start, at);
            span2.Text = Span(at, card.Start.AddSeconds(card.Seconds));
            (phrase1.Text, phrase2.Text) = (Said(lines[i - 1]), Said(lines[i]));
            clock.Text = Say.Clock(lines[i].Start);
            (earlier.IsEnabled, later.IsEnabled) = (i > 1, i < lines.Count - 1);
        }

        void Move(int by)
        {
            i = Math.Clamp(i + by, 1, lines.Count - 1);
            Show();
            rest.Start();
        }

        earlier = Ui.Push("Раньше", () => Move(-1), Glyph.Up);
        later = Ui.Push("Позже", () => Move(1), Glyph.Down);
        FrameworkElement place = clock;
        if (card.Sound)
        {
            var play = Ui.Plain(Ui.Row(6, Ui.Icon(Glyph.Play, 12).With(s => s.VerticalAlignment = VerticalAlignment.Center), clock), () => view.PlayFrom(Math.Max(0, lines[i].Start - 5)));
            (play.Padding, place) = (new Thickness(10, 5, 10, 6), play.Named("Слушать это место", tip: true));
        }

        place.HorizontalAlignment = HorizontalAlignment.Center;
        var sound = card.Sound ? "Звук и расшифровка разделятся" : "Расшифровка разделится";
        var after = Rewrites ? $"{sound} сразу, итоги Reco напишет заново." : card.Summary ? $"{sound} сразу, прежние итоги останутся у первой встречи." : $"{sound} сразу.";
        var body = Ui.Column(12, Ui.Box(Ui.Column(4, span1, name1, Small("Заканчивается так"), phrase1), 12), Ui.Columns(8, "auto * auto", earlier, place, later),
            Ui.Box(Ui.Column(4, span2, box, Small("Начинается так"), phrase2), 12), Small($"{after} Имена собеседников останутся."));
        body.Width = 420;
        Topics(hint);
        Show();
        var yes = await shell.Dialog("Разделить на две встречи", body, "Разделить");
        rest.Stop();
        asked++;
        if (!yes)
        {
            return;
        }

        var title = string.Join(' ', box.Text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries));
        view.Hush();
        var done = await Api.Ask("split", ("id", card.Id), ("line", i), ("start", (long)Math.Round(lines[i].Start * 1000)), ("title", title));
        Done(done, card.Id, card.Id, "Теперь это две встречи" + (Rewrites ? ", итоги готовятся" : ""));
    });

    private static Task<JsonNode?> Hint(Card card, int? line) => Api.Ask("split_hint", ("id", card.Id), ("line", line));

    /// <summary>Время и длина. Минуты считаются по часам, чтобы сходились с временем рядом.</summary>
    private static string Span(DateTime from, DateTime to)
    {
        static long Minute(DateTime t) => t.Ticks / TimeSpan.TicksPerMinute;
        return $"{from:HH:mm}–{to:HH:mm}, {Say.Length((int)Math.Max(1, Minute(to) - Minute(from)))}";
    }

    // ---------- объединить ----------

    public void Merge(MeetingView view) => shell.Try(async () =>
    {
        var card = view.Card;
        if (list.Before(card) is not { } before)
        {
            shell.Toast("Рядом больше нет встречи, с которой можно объединить");
            return;
        }

        static Border Part(Card c) => Ui.Box(Ui.Column(2, Ui.Text(Span(c.Start, c.End), 12, "text2"), Ui.Text(c.Topic, lines: 2)), 12);
        var gap = (int)Math.Round((card.Start - before.End).TotalMinutes);
        var topic = before.Title ?? card.Topic;
        var result = $"Получится {before.Start:HH:mm}–{card.End:HH:mm}, тема «{topic}»." + (gap > 0 ? $" Перерыв между записями, {Say.Length(gap)}, останется тишиной." : "");
        var both = (before.Sound || card.Sound, before.Text || card.Text) switch
        {
            (true, true) => "Звук и расшифровка соединятся",
            (true, false) => "Звук соединится",
            _ => "Расшифровка соединится",
        };
        var summary = Rewrites && (before.Text || card.Text);
        var after = summary ? $"{both} сразу, итоги Reco напишет заново." : before.Summary || card.Summary ? $"{both} сразу, итоги обеих встреч сложатся." : $"{both} сразу.";
        var body = Ui.Column(12, Ui.Column(8, Part(before), Part(card)), Ui.Text(result), Ui.Text($"{after} Имена собеседников останутся.", 12, "text2"));
        body.Width = 420;
        if (!await shell.Dialog("Объединить в одну встречу?", body, "Объединить"))
        {
            return;
        }

        view.Hush();
        var done = await Api.Ask("merge", ("first", before.Id), ("id", card.Id));
        Done(done, before.Id, card.Id, "Теперь это одна встреча" + (summary ? ", итоги готовятся" : ""));
    });

    // ---------- вернуть ----------

    /// <summary>Открывает новую встречу и предлагает вернуть прежние. <paramref name="back"/> — что было открыто.</summary>
    private void Done(JsonNode? done, string open, string back, string said)
    {
        list.Fresh(open);
        Offer(done.Str("key")!, back, said);
    }

    private void Offer(string key, string back, string said) => shell.Toast(said, "Вернуть", () => shell.Try(async () =>
    {
        list.Meeting?.Hush();
        try
        {
            await Api.Ask("undo", ("key", key));
        }
        catch (RecoException e)
        {
            // прежние встречи целы, можно попробовать ещё раз
            Offer(key, back, Say.Cap(e.Message));
            return;
        }

        list.Fresh(back);
        shell.Toast("Всё как было");
    }), () => shell.Try(async () =>
    {
        try
        {
            await Acts.Keep(Api.Ask("settle", ("key", key)));
        }
        catch (RecoException e)
        {
            // прежние записи подождут в стороне, их уберёт сама Reco
            Api.Log("settle", new JsonObject { ["text"] = e.Message }, "warn");
        }
    }));
}
