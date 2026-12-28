using System.Text.Json.Nodes;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using VirtualKey = Windows.System.VirtualKey;

namespace Reco.App;

/// <summary>Встреча: шапка, итоги, расшифровка, дорожки.</summary>
public sealed partial class MeetingView
{
    private readonly Shell shell;
    private readonly Records list;
    private readonly Acts acts;
    private readonly Parts parts;
    private readonly Grid view;
    private readonly Border head = new();
    private readonly Grid tabs = new() { Height = 44, Padding = new Thickness(12, 0, 12, 0), Visibility = Visibility.Collapsed };
    private readonly Grid panes = new();
    private readonly ScrollViewer sum = new() { HorizontalScrollMode = ScrollMode.Disabled };
    private readonly ScrollViewer text = new() { HorizontalScrollMode = ScrollMode.Disabled };
    private readonly Border middle = new() { BorderBrush = Paint.Of("divider"), BorderThickness = new Thickness(1, 0, 0, 0) };
    private readonly ItemsRepeater lines;
    private readonly Rows spoken;
    private readonly Dictionary<int, LineRow> rows = [];
    private readonly Beat clock;
    private readonly Player player;
    private Status work = new(quiet: false);
    private TextBlock? recClock;
    private Closing? closing;
    private TextBox? topic;
    private Look look;
    private string? raw;
    private string query = "";
    private int? go;
    private int now = -1;
    private bool editing, atText, dead, narrow;

    public Card Card { get; private set; }

    public string Id => Card.Id;

    public Meeting? Data { get; private set; }

    public UIElement View => view;

    public MeetingView(Shell shell, Records list, Card card)
    {
        (this.shell, this.list, Card, look) = (shell, list, card, card.Look);
        acts = new Acts(shell, list);
        parts = new Parts(shell, list);
        query = list.Query;
        spoken = new Rows(d => Build((Line)d));
        lines = new ItemsRepeater { ItemTemplate = spoken, Layout = new StackLayout() };
        clock = new Beat(100, () => Hub.Safely("проигрыватель", Follow));
        player = new Player(this);
        Grid.SetColumn(middle, 1);
        middle.Child = text;
        panes.Children.Add(sum);
        panes.Children.Add(middle);
        var top = new Border { Child = panes, BorderBrush = Paint.Of("divider"), BorderThickness = new Thickness(0, 1, 0, 0) };
        view = Ui.Rows("auto auto * auto", head, tabs, top, player.View);
        view.SizeChanged += (_, _) => Hub.Safely("встреча", Fit);
        Draw();
        Load();
    }

    // ---------- данные ----------

    private async void Load()
    {
        try
        {
            var fresh = await Api.Run("meeting", ("id", Id));
            var text_ = fresh!.ToJsonString();
            if (dead || text_ == raw || editing || topic is not null)
            {
                return;
            }

            raw = text_;
            Data = Meeting.Read(fresh);
            Card = Card.Read(fresh);
            look = Card.Look;
            Draw();
            if (go is { } n)
            {
                go = null;
                Go(n);
            }
            else if (query.Length > 0 || Person is not null)
            {
                Mark(query, jump: true);
            }
        }
        catch (RecoException e)
        {
            Api.Log("meeting", new JsonObject { ["folder"] = Id, ["text"] = e.Message }, "error");
            shell.Toast(Say.Cap(e.Message));
        }
        catch (Exception e)
        {
            Hub.Fault("встреча", e);
        }
    }

    /// <summary>Встреча на диске изменилась: перечитывает её, если это не правка прямо сейчас.</summary>
    public void Renew(Card card)
    {
        var changed = card.Look != look;
        (Card, look) = (card, card.Look);
        if (changed && !editing && topic is null)
        {
            Draw();
        }

        if (!editing && topic is null)
        {
            Load();
        }
    }

    public void Reread() => Load();

    public void Learned()
    {
        if (topic is null)
        {
            Head();
        }
    }

    public void Stop()
    {
        dead = true;
        if (topic is not null)
        {
            saveTopic?.Invoke();
        }

        clock.Drop();
        player.Close();
        lines.ItemsSource = null;
        spoken.Drop();
    }

    // ---------- раскладка ----------

    public void Fit()
    {
        var narrowNow = list.Narrow;
        if (narrowNow != narrow)
        {
            narrow = narrowNow;
            if (topic is null)
            {
                Head();
            }

            if (look != Look.Recording)
            {
                // содержимое не пересобираем: там может идти правка
                if (sum.Content is not null)
                {
                    sum.Content.As<StackPanel>().Padding = SumPad;
                }

                if (text.Content is not null)
                {
                    text.Content.As<StackPanel>().Padding = TextPad;
                }
            }
        }

        var tabbed = (list.Tabs || narrow) && look != Look.Recording;
        tabs.Visibility = tabbed ? Visibility.Visible : Visibility.Collapsed;
        panes.ColumnDefinitions.Clear();
        var alone = tabbed || look == Look.Recording;
        panes.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(alone && atText && look != Look.Recording ? 0 : 5, GridUnitType.Star) });
        panes.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(alone ? (atText && look != Look.Recording ? 7 : 0) : 7, GridUnitType.Star) });
        sum.Visibility = !alone || !atText || look == Look.Recording ? Visibility.Visible : Visibility.Collapsed;
        middle.Visibility = !alone || (atText && look != Look.Recording) ? Visibility.Visible : Visibility.Collapsed;
        middle.BorderThickness = new Thickness(alone ? 0 : 1, 0, 0, 0);
        if (tabs.Visibility == Visibility.Visible)
        {
            Tabs();
        }

        player.Fit(narrow, list.Tabs);
    }

    private void Tabs()
    {
        tabs.Children.Clear();
        var row = Ui.Row(4);
        foreach (var (name, on) in new[] { ("Итоги", !atText), ("Расшифровка", atText) })
        {
            var label = Ui.Text(name, bold: on, color: on ? "text" : "text2", wrap: false);
            var line = new Border { Height = 3, CornerRadius = new CornerRadius(1.5), Background = on ? Paint.Of("accent") : null, Margin = new Thickness(0, 6, 0, 0) };
            var button = Ui.Plain(Ui.Column(0, label, line), () => { atText = name == "Расшифровка"; Fit(); });
            button.Padding = new Thickness(12, 10, 12, 2);
            row.Children.Add(button.Named(name));
        }

        tabs.Children.Add(row);
        tabs.BorderBrush = Paint.Of("divider");
    }

    private void Draw()
    {
        Head();
        rows.Clear();
        (recClock, closing) = (null, null);
        if (look == Look.Recording)
        {
            sum.Content = Recording();
        }
        else
        {
            sum.Content = Summary();
            text.Content = Transcript();
        }

        player.Show();
        Fit();
        Tick();
    }

    // ---------- шапка ----------

    private void Head()
    {
        topic = null;
        var c = Card;
        var title = Ui.Text(c.Title ?? "Без темы, нажми, чтобы назвать", narrow ? 18 : 20, c.Title is null ? "text3" : "text", bold: true).Mark(query);
        var pen = Ui.Icon(Glyph.Edit, 14, "text3");
        pen.Opacity = 0;
        var name = Ui.Plain(Ui.Columns(8, "auto auto", title, pen), Rename);
        (name.Padding, name.Margin, name.HorizontalAlignment, name.HorizontalContentAlignment) = (new Thickness(6, 2, 6, 2), new Thickness(-6, -2, 0, -2), HorizontalAlignment.Left, HorizontalAlignment.Left);
        name.PointerEntered += (_, _) => pen.Opacity = 1;
        name.PointerExited += (_, _) => pen.Opacity = 0;
        name.Named("Изменить тему", tip: true);
        // колонка «auto» не даёт длинной теме переноситься
        name.SizeChanged += (_, _) => title.MaxWidth = Math.Max(120, head.ActualWidth - (narrow ? 60 : 280));

        var buttons = Ui.Row(4);
        if (narrow)
        {
            buttons.Children.Add(Ui.Tool(Glyph.Back, "К списку", list.ToList));
        }
        else
        {
            buttons.Children.Add(Ui.Tool(Glyph.Pane, list.ListHidden ? "Показать список" : "Скрыть список", () => { list.ToggleList(); Head(); }));
        }

        if (look != Look.Recording)
        {
            buttons.Children.Add(Ui.Tool(Glyph.Copy, "Копировать итоги", () => acts.Copy([Card])));
            buttons.Children.Add(Ui.Tool(Glyph.Refresh, "Повторить этап с другой моделью", () => acts.Retry([Card])));
            var more = Ui.Tool(Glyph.More, "Ещё", () => { });
            // пункты зависят от проигрывателя и соседних встреч, поэтому меню собирается перед показом
            var menu = Menu(new MenuFlyout());
            menu.Opening += (_, _) => Hub.Safely("меню", () => Menu(menu));
            more.Flyout = menu;
            buttons.Children.Add(more);
        }

        var body = Ui.Column(8);
        if (narrow)
        {
            body.Children.Add(buttons);
            body.Children.Add(name);
        }
        else
        {
            buttons.VerticalAlignment = VerticalAlignment.Top;
            body.Children.Add(Ui.Columns(16, "* auto", name, buttons));
        }

        var end = c.Recording ? $"с {c.Start:HH:mm}" : $"{c.Start:HH:mm}–{c.Start.AddSeconds(c.Seconds):HH:mm}";
        var day = (DateTime.Today - c.Start.Date).Days is 0 or 1 ? $"{Say.Day(c.Start)}, {Say.DayMonth(c.Start)}" : Say.Cap(Say.DayTitle(c.Start));
        var facts = $"{Hub.AppName(c.App)}  ·  {day}, {end}" + (c.Recording ? "" : $"  ·  {Say.Length(c.Minutes)}") + (c.Imported ? "  ·  из Amanu" : "");
        body.Children.Add(Ui.Columns(8, "auto *", Ui.AppIcon(c.App), Ui.Text(facts, color: "text2")));
        var people = c.People.Count > 0 ? string.Join(", ", c.People) : c.InCalendar ? "Участники в календаре не указаны" : Hub.Settings.Is("calendar") ? Data?.Other.Str("title") is null ? "В календаре встречи на это время нет" : "Этой встречи в календаре нет" : "Участники неизвестны, календарь не подключён";
        body.Children.Add(Ui.Columns(8, "20 *", Ui.Icon(Glyph.People, 14, c.People.Count > 0 ? "text2" : "text3").With(i => i.VerticalAlignment = VerticalAlignment.Top).With(i => i.Margin = new Thickness(0, 3, 0, 0)), Ui.Text(people, color: c.People.Count > 0 ? "text2" : "text3", lines: 3).Mark(query)));
        if (Other() is { } other)
        {
            body.Children.Add(other);
        }

        if (Like() is { } like)
        {
            body.Children.Add(like);
        }

        if (Trouble() is { } trouble)
        {
            body.Children.Add(trouble);
        }

        body.Margin = narrow ? new Thickness(16, 8, 16, 12) : new Thickness(24, 16, 20, 14);
        head.Child = body;
    }

    private MenuFlyout Menu(MenuFlyout menu)
    {
        menu.Items.Clear();
        menu.Items.Add(Ui.Item("Копировать итоги", Glyph.Copy, () => acts.Copy([Card])));
        menu.Items.Add(Ui.Item("Экспорт…", Glyph.Export, () => acts.Export([Card])));
        menu.Items.Add(Ui.Item("Повторить этап…", Glyph.Refresh, () => acts.Retry([Card])));
        if (!Card.InCalendar && Hub.Settings.Is("calendar"))
        {
            menu.Items.Add(Ui.Item("Найти в календаре", Glyph.Calendar, () => shell.Try(async () =>
            {
                await Api.Ask("calendar", ("id", Id));
                shell.Toast("Ищу встречу в календаре");
            })));
        }

        menu.Items.Add(Ui.Item("Открыть папку встречи", Glyph.OpenFolder, () => shell.Try(() => Api.Run("show", ("id", Id)))));
        var (split, before) = (Parts.CanSplit(Card, Data), list.Before(Card));
        if (split || before is not null)
        {
            menu.Items.Add(new MenuFlyoutSeparator());
        }

        if (split)
        {
            // звук не включали — место предложит Reco
            var here = player.At > 0 ? Data!.Lines.FindLastIndex(l => l.Start <= player.At) : (int?)null;
            menu.Items.Add(Ui.Item("Разделить здесь…", Glyph.Cut, () => parts.Split(this, here), here is null ? null : Say.Clock(player.At)));
        }

        if (before is not null)
        {
            menu.Items.Add(Ui.Item("Объединить с предыдущей…", Glyph.Merge, () => parts.Merge(this), $"{before.Start:HH:mm}"));
        }

        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Ui.Item("Удалить в корзину", Glyph.Trash, () => acts.Trash([Card])));
        return menu;
    }

    /// <summary>Меню реплики по правой кнопке.</summary>
    public void LineMenu(Line line, string picked, UIElement at, Windows.Foundation.Point? place)
    {
        var menu = new MenuFlyout();
        if (picked.Length > 0)
        {
            menu.Items.Add(Ui.Item("Копировать", Glyph.Copy, () => Shell.Copy(picked)));
        }

        if (Card.Sound)
        {
            menu.Items.Add(Ui.Item("Слушать отсюда", Glyph.Play, () => PlayFrom(line.Start)));
        }

        if (line.Index > 0 && Parts.CanSplit(Card, Data))
        {
            menu.Items.Add(Ui.Item("Разделить здесь…", Glyph.Cut, () => parts.Split(this, line.Index), Say.Clock(line.Start)));
        }

        if (menu.Items.Count > 0)
        {
            menu.ShowAt(at, new FlyoutShowOptions { Position = place });
        }
    }

    private Border? Other()
    {
        if (Data?.Other is not { } other || other.Str("title") is null)
        {
            return null;
        }

        var (from, to) = (DateTimeOffset.FromUnixTimeMilliseconds((long)other.Num("start")).LocalDateTime, DateTimeOffset.FromUnixTimeMilliseconds((long)other.Num("end")).LocalDateTime);
        return Ui.Bar("info", null, $"На это же время в календаре есть «{other.Str("title")}», {from:HH:mm}\u2060–\u2060{to:HH:mm}",
            Ui.Push("Это она", () => Edit("swap", "Тема и участники заменены"), Glyph.Swap), Ui.Push("Скрыть подсказку", () => Edit("keep", "Подсказка скрыта")));
    }

    private Border? Trouble()
    {
        if (look is Look.Broken or Look.Later && Card.Trouble is { } t)
        {
            var summary = t.Str("stage") == "summary";
            var (title, kind) = (summary ? "Итоги не готовы" : "Встреча не расшифрована", t.Str("kind"));
            var reason = Say.Cap(t.Str("text") ?? "причина в журнале").TrimEnd('.') + ".";
            if (look == Look.Later)
            {
                title = kind == "offline" ? "Итоги ждут сеть" : title;
                reason += $" Повторю сам в {Say.At(t.Num("next"))}.";
            }

            return Ui.Bar(look == Look.Later ? "warn" : "err", title, reason + (summary ? " Расшифровку можно читать." : ""),
                Ui.Push("Повторить сейчас", () => acts.Repeat([Card], summary ? "summary" : "text", [])),
                kind is "key" or "login" ? Ui.Push("Открыть настройки", () => shell.ShowSettings("summary")) : null);
        }

        return Data?.CallSilent == true && look == Look.Ready
            ? Ui.Bar("warn", "Собеседников не слышно", "В дорожке звонка тишина, записан только твой микрофон.") : null;
    }

    private void Rename()
    {
        var box = new TextBox { Text = Card.Title ?? "", FontSize = narrow ? 18 : 20, FontWeight = FontWeights.SemiBold, TextWrapping = TextWrapping.Wrap, PlaceholderText = "Тема встречи" }.Named("Тема встречи");
        var done = false;
        void End(bool save)
        {
            if (done)
            {
                return;
            }

            done = true;
            var title = string.Join(' ', box.Text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries));
            if (dead)
            {
                // окно закрывается: тему сохраняем, а перестраивать экран уже нельзя
                if (title != (Card.Title ?? ""))
                {
                    shell.Try(() => Acts.Keep(Api.Ask("title", ("id", Id), ("title", title))));
                }

                return;
            }

            Head();
            if (save && title != (Card.Title ?? ""))
            {
                Edit("title", "Тема сохранена", ("title", title));
            }
        }

        box.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Enter)
            {
                e.Handled = true;
                Hub.Safely("тема", () => End(true));
            }
        };
        box.LostFocus += (_, _) => Hub.Safely("тема", () => End(true));
        (cancelTopic, saveTopic) = (() => End(false), () => End(true));
        head.Child = new Border { Padding = narrow ? new Thickness(16, 8, 16, 12) : new Thickness(24, 14, 20, 14), Child = Ui.Column(8, box, Ui.Text("Enter — сохранить, Esc — оставить как было. Пустая строка вернёт тему из календаря.", 12, "text2")) };
        topic = box;
        box.Loaded += (_, _) => { box.Focus(FocusState.Programmatic); box.SelectAll(); };
    }

    private Action? cancelTopic, saveTopic;

    /// <summary>Правка встречи через reco.exe. Прежние файлы лежат в ответе, «Вернуть» отдаёт их обратно.</summary>
    private void Edit(string what, string said, params (string, JsonNode?)[] more) => shell.Try(async () =>
    {
        var id = Id;
        var undo = await Api.Ask(what, [("id", id), .. more]);
        Changed();
        if (undo is JsonObject { Count: > 0 })
        {
            shell.Toast(said + Others(undo), "Вернуть", () => shell.Try(async () =>
            {
                await Api.Ask("restore", ("id", id), ("files", undo.DeepClone()));
                Changed();
            }));
        }
        else
        {
            shell.Toast(said);
        }
    });

    private void Changed()
    {
        list.Again();
        Load();
    }

    // ---------- итоги ----------

    private Thickness SumPad => narrow ? new Thickness(16, 12, 16, 24) : new Thickness(24, 14, 24, 32);

    private Thickness TextPad => narrow ? new Thickness(4, 12, 4, 24) : new Thickness(12, 14, 12, 32);

    private StackPanel Pane(string title, FrameworkElement? act, params UIElement?[] items)
    {
        var head_ = Ui.Columns(8, "* auto", Ui.Text(title, bold: true, color: "text2").With(t => t.VerticalAlignment = VerticalAlignment.Center), act);
        head_.MinHeight = 32;
        head_.Margin = new Thickness(0, 0, 0, 4);
        var body = Ui.Column(0, [head_, .. items]);
        return body;
    }

    private StackPanel Summary()
    {
        var pad = SumPad;
        if (Data is null)
        {
            return Ui.Column(0);
        }

        if (Data.Sections.Count == 0)
        {
            var empty = Pane("Итоги", null, NoSummary());
            empty.Padding = pad;
            return empty;
        }

        if (editing)
        {
            var form = Pane("Итоги", null, SummaryForm());
            form.Padding = pad;
            return form;
        }

        var edit = Ui.Plain(Ui.Row(6, Ui.Icon(Glyph.Edit, 14), Ui.Text("Изменить", wrap: false)), () => { editing = true; sum.Content = Summary(); }).With(b => b.Padding = new Thickness(8, 4, 8, 5)).Named("Изменить итоги");
        var body = Pane("Итоги", edit);
        body.Padding = pad;
        foreach (var s in Data.Sections.Items())
        {
            if (s.Str("title") is { } title)
            {
                body.Children.Add(Ui.Text(title, bold: true).With(t => t.Margin = new Thickness(0, 14, 0, 4)));
            }

            var any = false;
            foreach (var l in s.List("lines"))
            {
                any = true;
                var words = Ui.Text(l.Str("text") ?? "").Mark(query).With(t => { t.IsTextSelectionEnabled = true; t.LineHeight = 21; });
                if (l.Is("item"))
                {
                    var row = Ui.Columns(0, "16 *", Ui.Text("•", color: "text2"), words);
                    row.Margin = new Thickness(4 + 16 * l.Num("level"), 2, 0, 2);
                    body.Children.Add(row);
                }
                else
                {
                    words.Margin = new Thickness(0, 1, 0, 3);
                    body.Children.Add(words);
                }
            }

            if (!any)
            {
                body.Children.Add(Ui.Text("Нет", color: "text3"));
            }
        }

        return body;
    }

    private StackPanel NoSummary()
    {
        switch (look)
        {
            case Look.Working or Look.Waiting:
                return Stages();
            case Look.Later when Card.Trouble.Str("kind") == "offline":
                return Ui.Empty(Glyph.Wifi, null, "Итогов пока нет, ждём подключения к сети.");
            case Look.Later or Look.Broken:
                return Ui.Empty(Glyph.Page, null, "Итоги появятся здесь, когда их удастся подготовить.");
        }

        if (!Card.Text)
        {
            return Card.Trouble is { } t ? Ui.Empty(Glyph.NoSound, null, Say.Cap(t.Str("text") ?? "в записи нет речи") + ".")
                : Ui.Empty(Glyph.Page, null, Card.Sound ? "Расшифровка выключена в настройках." : "Расшифровки нет, звука тоже.", Card.Sound ? Ui.Push("Расшифровать", () => acts.Repeat([Card], "text", [])) : null);
        }

        return Hub.WantsSummary ? Ui.Empty(Glyph.Page, null, "Итогов у этой встречи нет.", Ui.Push("Сделать итоги", () => acts.Repeat([Card], "summary", [])))
            : Ui.Empty(Glyph.Page, null, "Не выбрано, кто готовит итоги.", Ui.Push("Выбрать", () => shell.ShowSettings("summary")));
    }

    private StackPanel Stages()
    {
        var atSummary = Card.Text;
        var body = Ui.Column(0);
        void Add(FrameworkElement sign, string name, UIElement right)
        {
            var row = Ui.Columns(12, "18 * auto", sign, Ui.Text(name), right);
            row.Padding = new Thickness(0, 10, 0, 10);
            row.BorderBrush = Paint.Of("divider");
            row.BorderThickness = new Thickness(0, body.Children.Count == 0 ? 0 : 1, 0, 0);
            body.Children.Add(row);
        }

        static FontIcon Done() => Ui.Icon(Glyph.Ok, 16, "success");
        static FontIcon Next() => Ui.Icon(Glyph.History, 16, "text3");
        Add(Done(), "Запись", Ui.Text(Say.Length(Card.Minutes), color: "text2"));
        work = new Status(quiet: false);
        work.Show(Card);
        if (atSummary)
        {
            Add(Done(), "Расшифровка и голоса", Ui.Text("готово", color: "text2"));
        }

        Add(new Border(), atSummary ? "Итоги" : "Расшифровка и голоса", work.View);
        if (!atSummary && Hub.WantsSummary)
        {
            Add(Next(), "Итоги", Ui.Text("дальше", color: "text2"));
        }

        body.Children.Add(Ui.Text("Окно можно закрыть, пришлю уведомление.", 12, "text3").With(t => t.Margin = new Thickness(0, 12, 0, 0)));
        return body;
    }

    private StackPanel SummaryForm()
    {
        var body = Ui.Column(4);
        var boxes = new List<(string Title, bool Items, TextBox Box)>();
        foreach (var s in Data!.Sections.Items())
        {
            var (title, ls) = (s.Str("title") ?? "", s.List("lines").ToList());
            var items = ls.Count == 0 || ls.Any(l => l.Is("item"));
            var box = new TextBox { AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, MinHeight = 60 }.Named(title);
            box.Text = string.Join('\r', ls.Select(l => new string(' ', 2 * (int)l.Num("level")) + l.Str("text")));
            boxes.Add((title, items, box));
            body.Children.Add(Ui.Text(title, bold: true).With(t => t.Margin = new Thickness(0, 12, 0, 0)));
            body.Children.Add(box);
        }

        body.Children.Add(Ui.Text("Каждая строка станет отдельным пунктом. Заголовки закреплены: по ним итоги читают другие программы.", 12, "text3").With(t => t.Margin = new Thickness(0, 8, 0, 8)));
        body.Children.Add(Ui.Row(8, Ui.Push("Сохранить", () =>
        {
            var sections = new JsonArray();
            foreach (var (title, items, box) in boxes)
            {
                var ls = new JsonArray();
                foreach (var l in box.Text.Split(['\r', '\n'], StringSplitOptions.RemoveEmptyEntries).Where(l => l.Trim().Length > 0))
                {
                    ls.Add((JsonNode)new JsonObject { ["text"] = l.Trim(), ["item"] = items, ["level"] = items ? (l.Length - l.TrimStart().Length) / 2 : 0 });
                }

                sections.Add((JsonNode)new JsonObject { ["title"] = title, ["lines"] = ls });
            }

            editing = false;
            Edit("summary", "Итоги сохранены", ("sections", sections));
        }, look: "accent"), Ui.Push("Отменить", CancelSummary)));
        return body;
    }

    private void CancelSummary()
    {
        editing = false;
        sum.Content = Summary();
    }

    // ---------- расшифровка ----------

    private StackPanel Transcript()
    {
        var body = Pane("Расшифровка", null);
        body.Children[0].As<Grid>().Margin = new Thickness(12, 0, 12, 4);
        body.Padding = TextPad;
        if (Data is null)
        {
            return body;
        }

        if (Data.Lines.Count == 0)
        {
            body.Children.Add(Ui.Empty(Glyph.Text, null, look is Look.Working or Look.Waiting or Look.Later
                ? "Расшифровка появится, когда закончится обработка." + (Card.Sound ? " Звук уже можно слушать." : "") : "Расшифровки нет."));
            return body;
        }

        if (!Data.Split && Data.Voices.Count > 0 && Card.Sound)
        {
            body.Children.Add(Ui.Box(Ui.Columns(8, "* auto", Ui.Text("Голоса собеседников не разделены").With(t => t.VerticalAlignment = VerticalAlignment.Center),
                Ui.Push("Разделить", () => acts.Repeat([Card], "text", new JsonObject { ["voices"] = true }))), 8).With(b => b.Margin = new Thickness(12, 0, 12, 8)));
        }
        else if (player.Folded(Data).Select(id => Data.Voices.Find(v => v.Id == id)).FirstOrDefault(v => v is { Name: null }) is { } stranger)
        {
            var name = Ui.Push("Назвать", () => { });
            name.Flyout = Naming(stranger.Id);
            body.Children.Add(Ui.Box(Ui.Columns(8, "* auto", Ui.Text($"{stranger.Label} пока без имени").With(t => t.VerticalAlignment = VerticalAlignment.Center), name), 8).With(b => b.Margin = new Thickness(12, 0, 12, 8)));
        }

        lines.ItemsSource = Data.Lines;
        Ui.Move(lines, body);
        return body;
    }

    private UIElement Build(Line line)
    {
        var row = new LineRow(this, line, query, line.Index == now);
        rows[line.Index] = row;
        return row.View;
    }

    /// <summary>Имя говорящего: щелчок открывает «Кто это?».</summary>
    public FrameworkElement Who(string who, bool pen = false) => Who(who, pen, out _);

    /// <param name="label">Само имя: в нём подсвечиваются слова поиска. Дорожки при новом поиске не перерисовываются, там подсветки нет.</param>
    public FrameworkElement Who(string who, bool pen, out TextBlock label)
    {
        var name = Data!.Name(who);
        var voice = Data.Voices.Find(v => v.Id == who);
        label = Ui.Text(name, bold: true, color: Paint.Voice(Data.Lead(who)), wrap: false).Mark(pen ? "" : query);
        if (who == "me")
        {
            return label;
        }

        if (voice?.Name is null)
        {
            label.TextDecorations = Windows.UI.Text.TextDecorations.Underline;
        }

        UIElement face = label;
        if (pen && voice?.Name is null)
        {
            face = Ui.Columns(6, "auto auto", label, Ui.Icon(Glyph.Edit, 12, "text3"));
        }
        else if (pen && voice!.Auto)
        {
            var heard = Ui.Icon(Glyph.Mic, 12, "text3").Named("Имя поставлено по голосу", tip: true);
            face = Ui.Columns(6, "* auto", label, heard);
        }

        var button = Ui.Plain(face, () => { });
        button.HorizontalAlignment = HorizontalAlignment.Left;
        button.HorizontalContentAlignment = HorizontalAlignment.Left;
        button.Flyout = Naming(who);
        // на слух кнопки у разных людей должны различаться
        return button.Named(voice?.Name is null ? "Назвать собеседника" : "Исправить имя", tip: true).Named(voice?.Name is null ? $"Назвать собеседника: {name}" : $"Исправить имя: {name}");
    }

    private Flyout Naming(string who)
    {
        var flyout = new Flyout { Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedLeft };
        // поле сообщает о тексте, а поиск похожих отвечает и после закрытия карточки: трогать её тогда уже нельзя
        var shown = 0;
        flyout.Closed += (_, _) => shown++;
        flyout.Opening += (_, _) => Hub.Safely("имя", () =>
        {
            var mine = ++shown;
            var data = Data!;
            var voice = data.Voices.Find(v => v.Id == who);
            // у человека может быть несколько голосов: имя у них общее
            var voices = data.Same(who);
            var body = Ui.Column(12);
            body.Width = 292;
            var group = who == "them" && !data.Split && Card.People.Count > 1;
            void Set(string name)
            {
                shown++;
                flyout.Hide();
                name = name.Trim();
                if (name.Length > 0 && (name != voice?.Name || voice.Auto))
                {
                    Name(who, name);
                }
            }

            body.Children.Add(Ui.Text(voice?.Name is null ? "Кто это?" : "Исправить имя", bold: true));
            if (group)
            {
                body.Children.Add(Ui.Text("Все собеседники собраны в одной дорожке. Имя получат все их реплики.", color: "text2"));
            }

            var offers = Ui.Column(12);
            void Choice(string title, List<string> people)
            {
                var choice = Ui.Column(4, Ui.Text(title, 12, "text2"));
                foreach (var p in people)
                {
                    choice.Children.Add(Ui.Push(p, () => Set(p), Glyph.Person).With(b => { b.HorizontalAlignment = HorizontalAlignment.Stretch; b.HorizontalContentAlignment = HorizontalAlignment.Left; }));
                }

                if (people.Count > 0)
                {
                    offers.Children.Add(choice);
                }
            }

            player.NewSayers("card");
            if (voices.Count == 1 && Listen(who) is { } listen)
            {
                body.Children.Add(listen);
            }

            if (voice is { Name: { } heard, Auto: true })
            {
                body.Children.Add(Ui.Columns(8, "* auto", Ui.Text("Имя поставлено по голосу", color: "text2").With(t => t.VerticalAlignment = VerticalAlignment.Center), Ui.Push("Верно", () => Set(heard), Glyph.Check)));
            }

            var like = Knows && voice is { Name: null } ? voice.Like : null;
            void Offer(List<string> alike)
            {
                offers.Children.Clear();
                Choice("Похож по голосу", alike);
                Choice("Участники встречи, ещё не узнанные", [.. Card.People.Where(p => data.Voices.All(v => v.Name != p) && p != data.Me && !alike.Contains(p)).Take(12)]);
                offers.Visibility = offers.Children.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
            }

            body.Children.Add(offers);
            Offer(like is null ? [] : [like]);
            var box = new AutoSuggestBox { Header = offers.Children.Count > 0 ? "Или другое имя" : "Имя", Text = voice?.Name ?? "", PlaceholderText = "Имя и фамилия" };
            var familiar = list.Named.Union(Card.People).Where(p => p != data.Me).ToList();
            var n = data.Lines.Count(l => voices.Contains(l.Who));
            var note = Ui.Text("", 12, "text2");
            void Note()
            {
                var old = list.Named.Contains(box.Text.Trim());
                var knows = who == "them" || !Knows ? "" : old ? " Reco добавит этому человеку ещё один образец голоса." : " Reco запомнит голос и подпишет его в других встречах.";
                var where = voices.Count switch { 1 => "во всей встрече", 2 => "у обоих голосов", _ => "у всех голосов" };
                note.Text = $"Имя поменяется {where}: {Say.Count(n, "реплика", "реплики", "реплик")} и итоги.{knows}";
            }

            Note();
            box.TextChanged += (_, e) => Hub.Safely("имя", () =>
            {
                if (shown != mine)
                {
                    return;
                }

                Note();
                // выбор из списка и имя, которое стояло с самого начала, список не открывают
                if (e.Reason != AutoSuggestionBoxTextChangeReason.SuggestionChosen && box.Text != voice?.Name)
                {
                    var fit = Say.Like(box.Text, familiar).Take(6).ToList();
                    box.ItemsSource = fit is [var one] && one == box.Text ? new List<string>() : fit;
                }
            });
            box.QuerySubmitted += (_, e) => Hub.Safely("имя", () => Set(e.ChosenSuggestion as string ?? e.QueryText));
            body.Children.Add(box);
            body.Children.Add(note);
            body.Children.Add(Ui.Push("Применить", () => Set(box.Text), look: "accent").With(b => b.HorizontalAlignment = HorizontalAlignment.Stretch));
            for (var i = 0; voices.Count > 1 && i < voices.Count; i++)
            {
                body.Children.Add(Part(voices[i], i + 1, flyout));
            }

            if (voice?.Name is { } known)
            {
                body.Children.Add(Ui.Push("Все реплики этого человека", () => { flyout.Hide(); list.Only(known); }, Glyph.Search).With(b => b.HorizontalAlignment = HorizontalAlignment.Stretch));
            }

            flyout.Content = body;
            if (Knows && who != "them")
            {
                shell.Try(async () =>
                {
                    var alike = (await Api.Run("alike", ("id", Id), ("who", who))).Items().Select(p => p.ToString()).ToList();
                    if (shown == mine && alike.Count > 0 && !(alike.Count == 1 && alike[0] == like))
                    {
                        Offer(alike);
                        box.Header = "Или другое имя";
                    }
                });
            }
        });
        return flyout;
    }

    /// <summary>Подсвечивает найденное и встаёт на первое место в расшифровке.</summary>
    public void Mark(string words, bool jump)
    {
        query = words;
        if (Data is null)
        {
            return;
        }

        if (topic is null)
        {
            Head();
        }

        if (!editing && look != Look.Recording)
        {
            sum.Content = Summary();
        }

        foreach (var row in rows.Values)
        {
            row.Mark(words);
        }

        var q = Say.Fold(words.Trim());
        var own = Person;
        if (jump && (q.Length > 0 || own is not null) && Data.Lines.FindIndex(l => Say.Fold(l.Text).Contains(q) && (own is null || (l.Who != "me" && Data.Name(l.Who) == own))) is var n && n >= 0)
        {
            Bring(n);
        }
    }

    /// <summary>Переходит к реплике из поиска.</summary>
    public void Go(int line)
    {
        if (Data is null)
        {
            go = line;
            return;
        }

        atText = true;
        Fit();
        Bring(line);
        rows.GetValueOrDefault(line)?.Flash();
    }

    public void Bring(int line)
    {
        if (Data is null || line < 0 || line >= Data.Lines.Count || lines.Parent is null)
        {
            return;
        }

        lines.GetOrCreateElement(line).StartBringIntoView(new BringIntoViewOptions { VerticalAlignmentRatio = .4, AnimationDesired = false });
        lines.UpdateLayout();
    }

    // ---------- звук ----------

    public bool Dead => dead;

    public double Foot => player.View.ActualHeight;

    public void Say_(string text) => shell.Toast(text);

    public void Toggle() => player.Toggle();

    public void PlayFrom(double at) => player.PlayFrom(at);

    /// <summary>Отпускает звук на время работы с файлами встречи. Удалось — экран встречи уже другой, нет — звук снова доступен.</summary>
    public async Task<JsonNode?> Hush(Func<Task<JsonNode?>> work)
    {
        clock.Stop();
        player.Close();
        player.Held = true;
        try
        {
            return await work();
        }
        finally
        {
            player.Held = false;
        }
    }

    public void ShowText()
    {
        if (!atText && tabs.Visibility == Visibility.Visible)
        {
            atText = true;
            Fit();
        }
    }

    public void Clock(bool on)
    {
        if (on) clock.Start(); else clock.Stop();
        Follow();
    }

    private void Follow()
    {
        var was = player.On;
        player.Follow();
        if (was && !player.On)
        {
            clock.Stop();
        }

        Point(Data is null || (!player.On && player.At <= 0) ? -1 : Data.Lines.FindLastIndex(l => l.Start <= player.At), player.On && player.Saying is null);
    }

    private void Point(int line, bool bring)
    {
        if (line == now)
        {
            return;
        }

        var before = now;
        now = line;
        rows.GetValueOrDefault(before)?.Now(false);
        rows.GetValueOrDefault(line)?.Now(true);
        if (bring && line >= 0)
        {
            Bring(line);
        }
    }

    public void PointAt(double at)
    {
        var line = Data?.Lines.FindLastIndex(l => l.Start <= at) ?? -1;
        ShowText();
        Bring(line);
        Point(line, false);
    }

    // ---------- идёт запись ----------

    private StackPanel Recording()
    {
        recClock = Ui.Text("", 40, bold: true);
        var body = Ui.Empty(Glyph.Mic, null, "Расшифровка начнётся после созвона. Тему можно поправить уже сейчас.",
            Ui.Push("Стоп", () => acts.StopCall(Id), Glyph.Stop, "stop"), Ui.Push("Не сохранять эту встречу", () => acts.Discard(Id)));
        body.Children[0] = recClock;
        recClock.HorizontalAlignment = HorizontalAlignment.Center;
        closing = new Closing();
        (closing.View.Width, closing.View.Margin, closing.View.Visibility) = (340, new Thickness(0, 0, 0, 8), Visibility.Collapsed);
        closing.View.HorizontalAlignment = HorizontalAlignment.Center;
        body.Children.Insert(1, closing.View);
        return body;
    }

    public void Tick()
    {
        if (recClock is not null && Status.Call(Id) is { } call)
        {
            recClock.Text = call.Is("paused") ? $"Пауза, {Say.Clock(call.Num("seconds"))}" : Say.Clock(call.Num("seconds"));
            closing!.View.Visibility = Closing.On(call) ? Visibility.Visible : Visibility.Collapsed;
            closing.Tick(call);
        }

        work.Show(Card);
        player.Tick();
    }

    // ---------- клавиши ----------

    public bool Escape()
    {
        if (topic is not null)
        {
            cancelTopic?.Invoke();
            return true;
        }

        if (editing)
        {
            CancelSummary();
            return true;
        }

        return false;
    }
}

/// <summary>Реплика.</summary>
public sealed class LineRow
{
    private readonly Border view;
    private readonly FrameworkElement name;
    private readonly TextBlock words, at, title;
    private bool over, now, flash;

    public UIElement View => view;

    public LineRow(MeetingView meeting, Line line, string query, bool now)
    {
        at = Ui.Text(Say.Clock(line.Start), 12, "text3", wrap: false).With(t => { t.LineHeight = 20; t.LineStackingStrategy = LineStackingStrategy.BlockLineHeight; });
        words = Ui.Text(line.Text).With(t => { t.LineHeight = 21; t.IsTextSelectionEnabled = true; t.MaxWidth = 620; t.HorizontalAlignment = HorizontalAlignment.Left; }).Mark(query);
        view = new Border { CornerRadius = new CornerRadius(4), Padding = new Thickness(12, 7, 12, 8), Child = Ui.Columns(8, "48 *", at, Ui.Column(0, name = meeting.Who(line.Who, false, out title), words)) };
        view.PointerEntered += (_, _) => Hub.Safely("реплика", () => { over = true; Paint_(); });
        view.PointerExited += (_, _) => Hub.Safely("реплика", () => { over = false; Paint_(); });
        view.AddHandler(UIElement.TappedEvent, new TappedEventHandler((_, e) => Hub.Safely("реплика", () =>
        {
            // щелчок по имени открывает своё окошко, выделение текста звук не трогает
            var on = e.GetPosition(name);
            var named = line.Who != "me" && on.X >= 0 && on.X <= name.ActualWidth && on.Y >= 0 && on.Y <= name.ActualHeight;
            if (words.SelectedText.Length == 0 && !named)
            {
                meeting.PlayFrom(line.Start);
            }
        })), true);
        // у текста с выделением своё меню, поэтому просьбу ловим и на нём
        words.ContextFlyout = null;
        void Menu(UIElement sender, ContextRequestedEventArgs e) => Hub.Safely("реплика", () =>
        {
            e.Handled = true;
            meeting.LineMenu(line, words.SelectedText, view, e.TryGetPosition(view, out var place) ? place : null);
        });
        words.ContextRequested += Menu;
        view.ContextRequested += Menu;
        Now(now);
    }

    public void Mark(string query)
    {
        title.Mark(query);
        words.Mark(query);
    }

    public void Now(bool on)
    {
        now = on;
        Paint_();
    }

    public async void Flash()
    {
        flash = true;
        Paint_();
        await Task.Delay(1600);
        flash = false;
        Hub.Safely("реплика", Paint_);
    }

    private void Paint_()
    {
        view.Background = Paint.Of(flash ? "mark" : now ? "soft" : over ? "hover" : "layer");
        at.Foreground = Paint.Of(now || over ? "accenttext" : "text3");
    }
}
