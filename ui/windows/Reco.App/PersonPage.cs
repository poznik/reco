using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;

namespace Reco.App;

// Страница человека в разделе «Голоса»: его реплики по встречам, каждую можно послушать, и правка имени.
// Макет prototype/ui/settings.html.

/// <summary>Встреча, где человек говорил.</summary>
public sealed class Talk(JsonNode m)
{
    private readonly Card card = Card.Read(m);

    public string Id => card.Id;
    public string Topic => card.Topic;
    public string When => $"{Say.DayMonth(card.Start)}, {card.Start:HH:mm}";
    public bool Sound { get; } = m.Is("sound");
    public List<Reply> Replies { get; } = [.. m.List("lines").Select(l => new Reply((int)l.Num("i"), l.Num("start") / 1000, l.Num("end") / 1000, l.Str("text") ?? ""))];
}

/// <summary>Реплика человека, секунды.</summary>
public sealed class Reply(int index, double start, double end, string text)
{
    public int Index => index;
    public double Start => start;
    public double End => end;
    public string Text => text;
}

/// <summary>Строка на странице человека. Без реплики это заголовок встречи.</summary>
public sealed class Spoken(Talk talk, Reply? reply, bool first = false, bool last = false)
{
    public Talk Talk => talk;
    public Reply? Reply => reply;
    public bool First => first;
    public bool Last => last;
}

public sealed partial class SettingsPage
{
    /// <summary>Что звучит: образец голоса из списка или реплика со страницы человека.</summary>
    private sealed class Sounding(string key, string id, double from, double to)
    {
        public string Key => key;
        public string Id => id;
        public double From => from;
        public double To => to;
        public long Late { get; } = Environment.TickCount64 + 1500;
        /// <summary>Проигрыватель дошёл до этого места: до того он ещё показывает прежнее.</summary>
        public bool Begun { get; set; }
    }

    private Sounding? sounding;
    private Rows? replies;
    /// <summary>Строка, которая сейчас звучит: сколько уже сыграно. <c>null</c> гасит её.</summary>
    private Action<double?>? lit;

    /// <summary>Чья страница открыта в разделе «Голоса».</summary>
    public string? Person { get; private set; }

    /// <summary>Открывает страницу человека, <c>null</c> — список голосов.</summary>
    public void Meet(string? name)
    {
        if (left || name == Person)
        {
            return;
        }

        Person = name;
        turn++;
        Draw();
        scroll.ChangeView(null, 0, null, true);
    }

    public bool Escape()
    {
        if (Person is null)
        {
            return false;
        }

        Meet(null);
        return true;
    }

    // ---------- звук ----------

    /// <summary>Играет отрывок встречи. Второе нажатие на то же останавливает.</summary>
    private void Hear(string key, string id, double from, double to)
    {
        var again = sounding?.Key == key;
        Hush();
        if (!again)
        {
            Api.Call("load", ("id", id), ("at", from));
            // во встрече могли слушать быстрее, а голос узнают на обычной скорости
            Api.Call("rate", ("rate", 1.0));
            Api.Call("play", ("on", true));
            sounding = new Sounding(key, id, from, to);
        }
    }

    private void Hush()
    {
        if (sounding is not null)
        {
            Api.Call("close");
            sounding = null;
        }

        lit?.Invoke(null);
        lit = null;
    }

    private void Hearing()
    {
        if (sounding is not { } now)
        {
            return;
        }

        var (deck, late) = (Api.Call("deck"), Environment.TickCount64 > now.Late);
        var at = deck.Num("at");
        now.Begun |= deck.Str("id") == now.Id && at >= now.From - .5 && at < now.To;
        if (deck.Str("error") is { } error)
        {
            Hush();
            Api.Log("sound", new JsonObject { ["text"] = error }, "error");
            shell.Toast($"Звук не проигрывается: {error}");
        }
        else if (late && !now.Begun && deck.Num("total") == 0)
        {
            Hush();
            Api.Log("sound", new JsonObject { ["folder"] = now.Id, ["text"] = "в дорожках нет звука" }, "warn");
            shell.Toast("Звук этой встречи не открылся");
        }
        else if ((now.Begun && at >= now.To) || (late && (!deck.Is("on") || at >= now.To)))
        {
            Hush();
        }
        else if (now.Begun)
        {
            lit?.Invoke(Math.Clamp((at - now.From) / Math.Max(.1, now.To - now.From), 0, 1));
        }
    }

    // ---------- страница ----------

    private void OnePerson(string name)
    {
        const double High = 40;
        static Border Middle(UIElement item) => new() { MinHeight = High, Child = item };
        static T Centred<T>(T item) where T : FrameworkElement => item.With(i => i.VerticalAlignment = VerticalAlignment.Center);
        var up = Ui.Plain(Ui.Text("Голоса", 28, "text2", bold: true, wrap: false), () => Meet(null)).With(b => (b.Height, b.Padding, b.Margin) = (High, new Thickness(8, 0, 8, 0), new Thickness(-8, 0, 0, 0))).Named("К списку голосов", tip: true);
        var crumbs = new Flow { Gap = 4, Margin = new Thickness(0, 0, 0, 8) };
        foreach (var item in new UIElement[] { up, Middle(Centred(Ui.Icon("\uE76C", 14, "text3"))), Middle(Centred(Ui.Title(name))), Middle(Centred(Pen(name))) })
        {
            crumbs.Children.Add(item);
        }

        Add(crumbs);
        var about = Centred(Ui.Text("Читаю реплики…", color: "text2"));
        Add(Ui.Columns(12, "* auto", about, Forget(name)).With(g => g.Margin = new Thickness(0, 0, 0, 8)));
        var words = new TextBox { PlaceholderText = "Слова из реплик" }.Named("Слова из реплик");
        var search = new Grid { Visibility = Visibility.Collapsed };
        search.Children.Add(words);
        var lens = Ui.Icon(Glyph.Search, 14, "text2").With(i => (i.HorizontalAlignment, i.VerticalAlignment, i.Margin, i.IsHitTestVisible) = (HorizontalAlignment.Right, VerticalAlignment.Center, new Thickness(0, 0, 12, 0), false));
        search.Children.Add(lens);
        Add(search);
        var query = "";
        replies = new Rows(d => Build((Spoken)d, query));
        var list = new ItemsRepeater { ItemTemplate = replies, Layout = new StackLayout() };
        Add(list);
        var nothing = new Border { Visibility = Visibility.Collapsed };
        Add(nothing);
        live.Add(Hearing);

        List<Talk> all = [];
        void Show()
        {
            Hush();
            var q = Say.Fold(query);
            var shown = new List<Spoken>();
            foreach (var talk in all)
            {
                var fit = q.Length == 0 ? talk.Replies : [.. talk.Replies.Where(r => Say.Fold(r.Text).Contains(q, StringComparison.Ordinal))];
                if (fit.Count > 0)
                {
                    shown.Add(new Spoken(talk, null));
                    shown.AddRange(fit.Select((r, i) => new Spoken(talk, r, i == 0, i == fit.Count - 1)));
                }
            }

            list.ItemsSource = shown;
            nothing.Fill(shown.Count > 0 ? null : Ui.Empty(Glyph.Search, null, q.Length > 0 ? $"По запросу «{query}» ничего нет" : "Реплик нет"));
        }

        var now = turn;
        words.TextChanged += (_, _) => Hub.Safely("реплики", () =>
        {
            // поле сообщает о тексте и после ухода со страницы
            if (now == turn && !left && words.Text.Trim() is var text && text != query)
            {
                query = text;
                // у набранного на этом месте стоит крестик очистки
                lens.Visibility = text.Length > 0 ? Visibility.Collapsed : Visibility.Visible;
                Show();
            }
        });
        shell.Try(async () =>
        {
            var begun = System.Diagnostics.Stopwatch.StartNew();
            var found = await Api.Run("speech", ("name", name));
            if (now != turn || left)
            {
                return;
            }

            all = [.. found.Items().Select(m => new Talk(m)).Where(t => t.Replies.Count > 0)];
            var count = all.Sum(t => t.Replies.Count);
            about.Text = $"{Say.Count(all.Count, "встреча", "встречи", "встреч")}, {Say.Count(count, "реплика", "реплики", "реплик")}.{(all.Any(t => t.Sound) ? " Нажми на реплику, чтобы услышать её." : "")}";
            search.Visibility = count > 0 ? Visibility.Visible : Visibility.Collapsed;
            Show();
            Api.Log("person", new JsonObject { ["meetings"] = all.Count, ["silent"] = all.Count(t => !t.Sound), ["lines"] = count, ["ms"] = begun.ElapsedMilliseconds });
        });
    }

    private UIElement Build(Spoken row, string query) => row.Reply is { } reply ? Said(row, reply, query) : Heading(row.Talk);

    private Grid Heading(Talk talk)
    {
        var topic = Ui.Text(talk.Topic, bold: true, wrap: false);
        var open = Ui.Plain(topic, () => Hub.Safely("встреча", () =>
        {
            shell.ShowRecords();
            shell.Records.Open(talk.Id);
        })).With(b => (b.Height, b.Padding, b.Margin) = (32, new Thickness(8, 0, 8, 0), new Thickness(-8, 0, 0, 0))).Named("Открыть встречу", tip: true).Named($"Открыть встречу: {talk.Topic}");
        var rest = Ui.Row(8, Ui.Text(talk.When, 12, "text3", wrap: false), talk.Sound ? null : Ui.Text("звук удалён", 12, "text3", wrap: false));
        rest.VerticalAlignment = VerticalAlignment.Center;
        // обе колонки по содержимому: только так известно, сколько места нужно дате
        var line = Ui.Columns(8, "auto auto", open, rest);
        line.Margin = new Thickness(0, 16, 0, 4);
        // дата стоит сразу за темой, а длинная тема уступает ей место
        void Fit() => topic.MaxWidth = Math.Max(60, line.ActualWidth - rest.DesiredSize.Width - 24);
        line.SizeChanged += (_, _) => Hub.Safely("тема", Fit);
        return line;
    }

    private Border Said(Spoken row, Reply reply, string query)
    {
        var (talk, key) = (row.Talk, $"{row.Talk.Id} {reply.Index}");
        var sign = Ui.Icon(Glyph.Play, 12, "text2").With(i => (i.VerticalAlignment, i.Margin) = (VerticalAlignment.Top, new Thickness(0, 4, 0, 0)));
        var at = Ui.Text(Say.Clock(reply.Start), 12, "text2", wrap: false).With(t => (t.LineHeight, t.LineStackingStrategy) = (20, LineStackingStrategy.BlockLineHeight));
        var body = Ui.Columns(12, "16 48 *", talk.Sound ? sign : null, at, Ui.Text(reply.Text).Mark(query));
        var bar = new Border { Height = 2, Width = 0, Background = Paint.Of("accent"), HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Bottom, IsHitTestVisible = false };
        var place = new Grid();
        var (top, bottom) = (row.First ? 4 : 0, row.Last ? 4 : 0);
        var card = Ui.Box(place);
        (card.CornerRadius, card.BorderThickness) = (new CornerRadius(top, top, bottom, bottom), new Thickness(1, row.First ? 1 : 0, 1, 1));
        if (!talk.Sound)
        {
            body.Margin = new Thickness(16, 10, 16, 10);
            place.Children.Add(body);
            return card;
        }

        var button = Ui.Plain(body, () => { });
        (button.HorizontalAlignment, button.HorizontalContentAlignment, button.Padding, button.CornerRadius) = (HorizontalAlignment.Stretch, HorizontalAlignment.Stretch, new Thickness(16, 10, 16, 10), new CornerRadius(top, top, bottom, bottom));
        void Paint_(double? part)
        {
            var on = part is not null;
            (sign.Glyph, sign.Foreground) = (on ? Glyph.Stop : Glyph.Play, Paint.Of(on ? "accenttext" : "text2"));
            place.Background = on ? Paint.Of("soft") : null;
            bar.Width = (part ?? 0) * place.ActualWidth;
            button.Named($"{(on ? "Остановить" : "Послушать")}: {Say.Clock(reply.Start)}, {reply.Text}");
        }

        button.Click += (_, _) => Hub.Safely("реплика", () =>
        {
            Hear(key, talk.Id, reply.Start, reply.End);
            if (sounding is not null)
            {
                Api.Log("replica", new JsonObject { ["folder"] = talk.Id, ["line"] = reply.Index, ["seconds"] = Math.Round(reply.End - reply.Start, 1) });
                lit = Paint_;
                lit(0);
            }
        });
        place.Children.Add(button);
        place.Children.Add(bar);
        Paint_(null);
        if (sounding?.Key == key)
        {
            // строку прокрутили и вернули, а реплика ещё звучит
            lit = Paint_;
            lit(0);
        }

        return card;
    }

    private Button Forget(string name) => Ui.Push("Забыть голос", () => shell.Try(async () =>
    {
        var prints = await Api.Ask("forget_voice", ("name", name));
        if (Person == name)
        {
            Meet(null);
        }

        shell.Toast("Голос забыт. Имена в прошлых встречах остались", "Вернуть", () => shell.Try(async () =>
        {
            await Api.Ask("remember_voice", ("prints", prints?.DeepClone()));
            if (Section == "voices" && Person is null)
            {
                Meet(name);
            }
        }));
    })).Named($"Забыть голос: {name}").With(b => b.VerticalAlignment = VerticalAlignment.Center);

    // ---------- имя ----------

    /// <summary>Карандаш: карточка «Исправить имя».</summary>
    private Button Pen(string old)
    {
        var button = Ui.Tool(Glyph.Edit, "Исправить имя", () => { }).Named($"Исправить имя: {old}");
        var flyout = new Flyout { Placement = FlyoutPlacementMode.BottomEdgeAlignedLeft };
        // поле сообщает о тексте и после закрытия карточки: трогать её тогда уже нельзя
        var shown = 0;
        flyout.Closed += (_, _) => shown++;
        flyout.Opening += (_, _) => Hub.Safely("имя", () =>
        {
            var mine = ++shown;
            var others = shell.Records.Named.Where(n => n != old).ToList();
            var box = new TextBox { Text = old, PlaceholderText = "Имя и фамилия" }.Named("Имя");
            var offers = Ui.Column(4);
            var note = Ui.Text("", 12, "text2");
            void Go()
            {
                var name = Tidy(box.Text);
                if (shown == mine && name.Length > 0 && name != old)
                {
                    flyout.Hide();
                    Rename(old, name);
                }
            }

            var go = Ui.Push("Применить", Go, look: "accent").With(b => b.HorizontalAlignment = HorizontalAlignment.Stretch);
            void Fill()
            {
                var name = Tidy(box.Text);
                var both = others.Contains(name);
                note.Text = both ? $"«{name}» уже есть. Два голоса станут одним человеком." : "Имя поменяется во всех расшифровках и итогах этого человека.";
                var label = both ? "Объединить" : "Применить";
                go.Content.As<TextBlock>().Text = label;
                go.Named(label);
                go.IsEnabled = name.Length > 0 && name != old;
                offers.Children.Clear();
                foreach (var one in name == old || both ? [] : Say.Like(name, others).Take(4))
                {
                    offers.Children.Add(Ui.Push(one, () =>
                    {
                        box.Text = one;
                        go.Focus(FocusState.Programmatic);
                    }, Glyph.Person).With(b => (b.HorizontalAlignment, b.HorizontalContentAlignment) = (HorizontalAlignment.Stretch, HorizontalAlignment.Left)));
                }

                offers.Visibility = offers.Children.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
            }

            box.TextChanged += (_, _) => Hub.Safely("имя", () =>
            {
                if (shown == mine)
                {
                    Fill();
                }
            });
            box.KeyDown += (_, e) => Hub.Safely("имя", () =>
            {
                if (e.Key == Windows.System.VirtualKey.Enter)
                {
                    e.Handled = true;
                    Go();
                }
            });
            Fill();
            var body = Ui.Column(12, Ui.Text("Исправить имя", bold: true), box, offers, note, go);
            body.Width = 292;
            flyout.Content = body;
            box.SelectAll();
        });
        button.Flyout = flyout;
        return button;
    }

    /// <summary>Как имя запишет Reco: без лишних пробелов.</summary>
    private static string Tidy(string name) => string.Join(' ', name.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries));

    private void Rename(string old, string name) => shell.Try(async () =>
    {
        var done = await Api.Ask("rename_voice", ("name", old), ("to", name));
        Renamed(old, name);
        shell.Toast($"{old} теперь {name}, {Say.Count((int)done.Num("meetings"), "встреча", "встречи", "встреч")}", "Вернуть", () => shell.Try(async () =>
        {
            await Api.Ask("restore_voice", ("was", done?["was"]?.DeepClone()), ("name", name));
            Renamed(name, old);
        }));
    });

    /// <summary>Имя уже другое: страница показывает нового человека, список перечитан.</summary>
    private void Renamed(string old, string name)
    {
        shell.Records.Again();
        if (Person == old)
        {
            Meet(name);
        }
        else if (Section == "voices" && Person is null)
        {
            Draw();
        }
    }
}
