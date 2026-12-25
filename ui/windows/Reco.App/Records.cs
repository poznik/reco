using System.Text.Json.Nodes;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using VirtualKey = Windows.System.VirtualKey;

namespace Reco.App;

/// <summary>День в списке.</summary>
public sealed record Day(DateTime Date, int Count, int Minutes);

/// <summary>Встреча в списке и то, что в ней нашлось.</summary>
public sealed record Entry(Card Card, JsonNode? Found);

/// <summary>Записи: список слева, встреча справа. Макет prototype/ui/a.html.</summary>
public sealed class Records : IPage
{
    private readonly Shell shell;
    private readonly Grid view = new();
    private readonly Grid side;
    private readonly Border tools = new() { MinHeight = 44, Padding = new Thickness(16, 4, 12, 8) };
    private readonly Border chip = new() { Visibility = Visibility.Collapsed }, offers = new() { Visibility = Visibility.Collapsed };
    private readonly TextBlock foundText = Ui.Text("", 12, "text2").With(t => t.Margin = new Thickness(16, 0, 16, 6));
    private readonly ScrollViewer scroll;
    private readonly ItemsRepeater repeater;
    private readonly Border pinned;
    private readonly Border nothing = new();
    private readonly Border detail;
    private readonly Border empty = new() { Background = Paint.Of("layer") };
    private readonly AutoSuggestBox search;
    private readonly Beat typing;
    private readonly Dictionary<string, Row> rows = [];
    private readonly HashSet<string> hidden = [];
    private List<Card> cards = [];
    private List<object> shown = [];
    private Dictionary<string, JsonNode>? found;
    private string? listText, anchor, wanted;
    private bool rebuild;
    private (string? Folder, string Kinds) seen;
    private bool atMeeting, hideList, left;
    private int asked;

    public MeetingView? Meeting { get; private set; }

    public string? Id { get; private set; }

    public string Query { get; private set; } = "";

    /// <summary>Ищем только в репликах этого человека.</summary>
    public string? Person { get; private set; }

    public string App { get; private set; } = "";

    public string State { get; private set; } = "";

    public HashSet<string> Picked { get; } = [];

    public FrameworkElement View => view;

    public FrameworkElement Middle => search;

    /// <summary>Кого уже называли в любой встрече, сначала частые.</summary>
    public List<string> Named => [.. cards.SelectMany(c => c.Speakers).GroupBy(n => n).OrderByDescending(g => g.Count()).Select(g => g.Key)];

    public Records(Shell shell, string? open = null)
    {
        this.shell = shell;
        Id = open;
        search = new AutoSuggestBox
        {
            PlaceholderText = Anyone, QueryIcon = Ui.Icon(Glyph.Search, 14, "text2"), MinWidth = 0,
            HorizontalAlignment = HorizontalAlignment.Stretch,
        }.Named("Поиск по записям");
        typing = new Beat(180, () => Hub.Safely("поиск", () =>
        {
            // поле сообщает о тексте и после закрытия окна, читать его тогда уже нельзя
            if (!left)
            {
                Find(search.Text);
            }
        }), once: true);
        search.TextChanged += (_, _) => typing.Start();
        search.QuerySubmitted += (_, _) => Find(search.Text);

        repeater = new ItemsRepeater { ItemTemplate = new Rows(Build), Layout = new StackLayout() };
        scroll = new ScrollViewer { Content = repeater, Padding = new Thickness(8, 0, 8, 0), HorizontalScrollMode = ScrollMode.Disabled };
        scroll.ViewChanged += (_, _) => Hub.Safely("день", Pin);
        repeater.SizeChanged += (_, _) => Hub.Safely("день", Pin);
        pinned = new Border { VerticalAlignment = VerticalAlignment.Top, Margin = new Thickness(8, 0, 14, 0), Background = Paint.Of("mica"), Visibility = Visibility.Collapsed };
        var list = new Grid();
        list.Children.Add(scroll);
        list.Children.Add(pinned);
        list.Children.Add(nothing);
        side = Ui.Rows("auto auto auto auto *", tools, chip, foundText, offers, list);
        detail = new Border
        {
            Background = Paint.Of("layer"), BorderBrush = Paint.Of("stroke"), BorderThickness = new Thickness(1, 1, 0, 0),
            CornerRadius = new CornerRadius(8, 0, 0, 0),
        };
        Grid.SetColumn(detail, 1);
        Grid.SetColumnSpan(empty, 2);
        view.ColumnDefinitions.Add(new ColumnDefinition());
        view.ColumnDefinitions.Add(new ColumnDefinition());
        view.Children.Add(side);
        view.Children.Add(detail);
        view.Children.Add(empty);
        view.SizeChanged += (_, _) => Hub.Safely("раскладка", Fit);
        Hub.Moved += Reload;
        Hub.Ticked += Tick;
        Hub.Learned += Learned;
        Tools();
        Reload();
    }

    public double Foot => Meeting?.Foot ?? 0;

    public void Enter()
    {
        if (Meeting is { Dead: true } old)
        {
            // пока открыты настройки, встреча не играет и не обновляется
            Swap(new MeetingView(shell, this, Known(old.Id) ?? old.Card));
        }
    }

    public void Leave() => Meeting?.Stop();

    public void Close()
    {
        left = true;
        typing.Drop();
        Hub.Moved -= Reload;
        Hub.Ticked -= Tick;
        Hub.Learned -= Learned;
        Meeting?.Stop();
    }

    // ---------- раскладка ----------

    public bool Narrow => view.ActualWidth < 860;

    public bool Tabs => !hideList && view.ActualWidth < 1180;

    public bool ListHidden => hideList;

    private void Fit()
    {
        var (list, card) = Narrow ? (atMeeting ? 0 : 1, atMeeting ? 1 : 0) : (hideList ? 0 : 1, 1);
        var width = view.ActualWidth < 1180 ? 348 : 372;
        side.Visibility = list == 1 ? Visibility.Visible : Visibility.Collapsed;
        detail.Visibility = card == 1 ? Visibility.Visible : Visibility.Collapsed;
        view.ColumnDefinitions[0].Width = list == 0 ? new GridLength(0) : Narrow ? new GridLength(1, GridUnitType.Star) : new GridLength(width);
        view.ColumnDefinitions[1].Width = card == 0 ? new GridLength(0) : new GridLength(1, GridUnitType.Star);
        Meeting?.Fit();
    }

    public void ToggleList()
    {
        hideList = !hideList;
        Fit();
    }

    public void ToList()
    {
        atMeeting = false;
        Fit();
    }

    // ---------- список ----------

    public Card? Find(Func<Card, bool> what) => cards.Find(c => what(c));

    public Card? Known(string id) => cards.Find(c => c.Id == id);

    /// <summary>Предыдущая встреча того же дня, если она кончилась не раньше чем за полчаса.</summary>
    public Card? Before(Card card)
    {
        if (!Parts.Still(card))
        {
            return null;
        }

        var near = cards.Where(c => c.Id != card.Id && !hidden.Contains(c.Id) && c.Start.Date == card.Start.Date && c.Start < card.Start && c.End <= card.Start.AddMinutes(1)).MaxBy(c => c.End);
        // без расшифровки соединяется только то, в чём нет речи
        static bool Quiet(Card c) => c.Trouble.Str("kind") == "empty";
        var ready = near is not null && Parts.Still(near) && (near.Text == card.Text || Quiet(near) || Quiet(card));
        return ready && card.Start - near!.End <= TimeSpan.FromMinutes(30) ? near : null;
    }

    /// <summary>Встречи поделились или соединились: перечитывает список и открывает встречу с начала.</summary>
    public void Fresh(string id)
    {
        (wanted, listText, rebuild) = (id, null, true);
        Reload();
    }

    /// <summary>Перечитать список сейчас, не дожидаясь вестей от диска.</summary>
    public void Again() => Reload();

    private async void Reload()
    {
        var n = ++asked;
        try
        {
            // тысячи встреч с холодного диска читаются секунды, поэтому свежие показываем сразу
            if (listText is null && cards.Count == 0)
            {
                var newest = await Api.Run("list", ("first", First));
                var more = newest.Items().Count() == First;
                await Take(newest!, n, more);
                if (!more)
                {
                    return;
                }
            }

            await Take((await Api.Run("list"))!, n, more: false);
        }
        catch (RecoException e)
        {
            shell.Toast(Say.Cap(e.Message));
        }
        catch (Exception e)
        {
            Hub.Fault("список", e);
        }
    }

    private const int First = 60;

    /// <summary>Пока показаны только свежие встречи, а остальные ещё читаются.</summary>
    private bool part;

    private async Task Take(JsonNode fresh, int n, bool more)
    {
        var text = fresh.ToJsonString();
        if (left || n != asked || (text == listText && part == more))
        {
            return;
        }

        (listText, part) = (text, more);
        cards = [.. fresh.Items().Select(Card.Read)];
        if (Query.Length > 0 || Person is not null)
        {
            await Look();
        }

        Fill();
        Tools();
    }

    private const string Anyone = "Тема, участник или слова из разговора";

    /// <summary>Показывает реплики одного человека. <c>null</c> — снова искать у всех.</summary>
    public void Only(string? person)
    {
        Person = person;
        search.PlaceholderText = person is null ? Anyone : "Слова из реплик этого человека";
        search.Text = "";
        Find("", force: true);
        if (!Rehearsal.On)
        {
            search.Focus(FocusState.Programmatic);
        }
    }

    private async void Find(string text, bool force = false)
    {
        typing.Stop();
        text = text.Trim();
        if (text == Query && !force)
        {
            return;
        }

        Query = text;
        var person = Person;
        try
        {
            await Look();
            if (text != Query || person != Person || left)
            {
                return;
            }

            if (Narrow)
            {
                atMeeting = false;
                Fit();
            }

            Fill();
            Meeting?.Mark(Query, jump: Person is not null);
        }
        catch (Exception e)
        {
            Hub.Fault("поиск", e);
        }
    }

    private async Task Look()
    {
        var (query, person) = (Query, Person);
        if (query.Length == 0 && person is null)
        {
            found = null;
            return;
        }

        var answer = await Api.Run("search", ("q", query), ("person", person));
        if ((query, person) == (Query, Person))
        {
            found = answer.Items().ToDictionary(f => f.Str("id")!, f => f);
        }
    }

    private bool Fits(Card c) => !hidden.Contains(c.Id) && (App.Length == 0 || (c.App ?? "-") == App) && State switch
    {
        "ok" => c.Look == Reco.App.Look.Ready,
        "busy" => c.Look is Reco.App.Look.Recording or Reco.App.Look.Working or Reco.App.Look.Waiting or Reco.App.Look.Later,
        "bad" => c.Look == Reco.App.Look.Broken,
        _ => true,
    } && (found is null || found.ContainsKey(c.Id));

    private IEnumerable<Entry> Entries => shown.OfType<Entry>();

    /// <summary>Собирает строки заново. Место прокрутки остаётся.</summary>
    private void Fill()
    {
        var list = new List<object>();
        foreach (var day in cards.Where(Fits).GroupBy(c => c.Start.Date))
        {
            var ofDay = day.ToList();
            list.Add(new Day(day.Key, ofDay.Count, ofDay.Sum(c => c.Minutes)));
            list.AddRange(ofDay.Select(c => new Entry(c, found?.GetValueOrDefault(c.Id))));
        }

        shown = list;
        seen = Kinds();
        rows.Clear();
        repeater.ItemsSource = list;
        var visible = Entries.ToList();
        var hits = visible.Sum(e => (int)e.Found.Num("total"));
        foundText.Visibility = found is not null && Person is null && visible.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        chip.Fill(Person is null ? null : Chip(Person, hits, visible.Count));
        offers.Fill(Offers());
        foundText.Text = Say.Count(visible.Count, "встреча", "встречи", "встреч") + (hits > 0 ? $", {Say.Count(hits, "совпадение", "совпадения", "совпадений")} в разговорах" : "");
        empty.Visibility = cards.All(c => hidden.Contains(c.Id)) ? Visibility.Visible : Visibility.Collapsed;
        if (empty.Visibility == Visibility.Visible)
        {
            empty.Child = NoMeetings();
        }

        nothing.Child = visible.Count == 0 && cards.Count > 0 ? NothingFound() : null;
        Pin();
        Settle();
    }

    /// <summary>Чьи реплики показаны и сколько их.</summary>
    private Grid Chip(string person, int hits, int meetings)
    {
        var name = Ui.Text($"Говорит {person}", wrap: false);
        name.VerticalAlignment = VerticalAlignment.Center;
        var pill = new Border { CornerRadius = new CornerRadius(14), Background = Paint.Of("soft"), Padding = new Thickness(10, 2, 2, 2), HorizontalAlignment = HorizontalAlignment.Left, Child = Ui.Columns(6, "* auto", name, Ui.Tool(Glyph.X, "Искать у всех", () => Only(null), side: 24, size: 10)) };
        var sum = Ui.Text($"{Say.Count(hits, "реплика", "реплики", "реплик")}, {Say.Count(meetings, "встреча", "встречи", "встреч")}", 12, "text2", wrap: false);
        sum.Margin = new Thickness(2, 4, 0, 0);
        var both = Ui.Rows("auto auto", pill, sum);
        both.Margin = new Thickness(16, 0, 16, 6);
        return both;
    }

    /// <summary>В запросе похоже на имя: предлагает реплики этого человека.</summary>
    private StackPanel? Offers()
    {
        var q = Say.Fold(Query);
        if (Person is not null || q.Length < 2)
        {
            return null;
        }

        var panel = Ui.Column(4);
        panel.Margin = new Thickness(8, 0, 8, 4);
        foreach (var one in cards.SelectMany(c => c.Speakers).Where(n => Say.Fold(n).Contains(q)).GroupBy(n => n).OrderByDescending(g => g.Count()).Take(2))
        {
            var sum = Ui.Text(Say.Count(one.Count(), "встреча", "встречи", "встреч"), 12, "text3", wrap: false);
            var name = Ui.Text($"Что говорит {one.Key}", wrap: false).Mark(Query);
            name.VerticalAlignment = sum.VerticalAlignment = VerticalAlignment.Center;
            var button = Ui.Plain(Ui.Columns(8, "auto * auto", Ui.Icon(Glyph.Person, 14), name, sum), () => Only(one.Key)).Named($"Что говорит {one.Key}");
            (button.HorizontalAlignment, button.HorizontalContentAlignment, button.MinHeight, button.Padding) = (HorizontalAlignment.Stretch, HorizontalAlignment.Stretch, 36, new Thickness(8, 4, 8, 4));
            panel.Children.Add(Ui.Box(button));
        }

        return panel.Children.Count > 0 ? panel : null;
    }

    /// <summary>Решает, какая встреча открыта.</summary>
    private void Settle()
    {
        if (wanted is not null && Known(wanted) is not null)
        {
            var id = wanted;
            wanted = null;
            Open(id);
            return;
        }

        if (wanted is not null && part)
        {
            // нужная встреча старая и ещё не прочитана
            return;
        }

        var card = Id is null ? null : Known(Id);
        if (card is null || hidden.Contains(card.Id))
        {
            card = Entries.Select(e => e.Card).FirstOrDefault(c => c.Look == Reco.App.Look.Ready && c.Text) ?? Entries.FirstOrDefault()?.Card;
        }

        if (card is null)
        {
            Id = null;
            Swap(null);
            detail.Child = Ui.Empty(Glyph.List, null, "Выбери встречу в списке.");
        }
        else if (Meeting is null || Meeting.Id != card.Id)
        {
            Id = card.Id;
            Swap(new MeetingView(shell, this, card));
        }
        else
        {
            Meeting.Renew(card);
        }
    }

    private void Swap(MeetingView? next)
    {
        Meeting?.Stop();
        Meeting = next;
        if (Picked.Count == 0)
        {
            detail.Child = next?.View;
        }
    }

    /// <summary>Открывает встречу. <paramref name="line"/> — реплика, к которой перейти.</summary>
    public void Open(string id, int? line = null)
    {
        if (Known(id) is not { } card)
        {
            wanted = id;
            Reload();
            return;
        }

        var before = Id;
        Id = id;
        atMeeting = true;
        if (Meeting?.Id != id || rebuild)
        {
            rebuild = false;
            Swap(new MeetingView(shell, this, card));
        }

        Refresh(before);
        Refresh(id);
        Fit();
        if (line is { } n)
        {
            Meeting!.Go(n);
        }
        else if (Query.Length > 0 || Person is not null)
        {
            Meeting!.Mark(Query, jump: true);
        }
    }

    private void Refresh(string? id)
    {
        if (id is not null && rows.TryGetValue(id, out var row))
        {
            row.Refresh();
        }
    }

    private (string?, string) Kinds() => (Hub.Now.Str("folder"), string.Join(',', cards.Select(c => (int)c.Look)));

    private void Tick()
    {
        var now = Kinds();
        if (now != seen)
        {
            // встреча перешла на другой этап: меняются строка, фильтры и сама встреча
            Fill();
        }

        foreach (var row in rows.Values)
        {
            row.Tick();
        }

        Meeting?.Tick();
        if (!Hub.Alive != (tools.Tag is true))
        {
            Tools();
        }
    }

    private void Learned()
    {
        Tools();
        Fill();
        Meeting?.Learned();
    }

    // ---------- строки ----------

    private UIElement Build(object data)
    {
        if (data is Day day)
        {
            return DayHead(day, new Thickness(8, 10, 8, 6));
        }

        var row = new Row(this, (Entry)data);
        rows[row.Entry.Card.Id] = row;
        return row.View;
    }

    private static Grid DayHead(Day day, Thickness margin)
    {
        var sum = Ui.Text($"{Say.Count(day.Count, "встреча", "встречи", "встреч")}, {Say.Length(day.Minutes)}", 12, "text3", wrap: false);
        sum.VerticalAlignment = VerticalAlignment.Center;
        var name = Ui.Text(Say.DayTitle(day.Date), bold: true, wrap: false);
        var head = Ui.Columns(12, "* auto", name, sum);
        head.Margin = margin;
        head.SizeChanged += (_, e) => name.Text = e.NewSize.Width < 330 ? $"{Say.Day(day.Date)}, {Say.DayMonth(day.Date)}" : Say.DayTitle(day.Date);
        return head;
    }

    /// <summary>Заголовок дня держится сверху, пока видны его встречи.</summary>
    private void Pin()
    {
        var index = -1;
        for (var i = 0; i < VisualTreeHelper.GetChildrenCount(repeater); i++)
        {
            var child = VisualTreeHelper.GetChild(repeater, i).As<FrameworkElement>();
            var n = repeater.GetElementIndex(child);
            var top = child.ActualOffset.Y - scroll.VerticalOffset;
            if (n >= 0 && top <= 0 && top + child.ActualHeight > 0)
            {
                index = n;
            }
        }

        var day = index < 0 || scroll.VerticalOffset <= 0 ? null : shown.Take(index + 1).OfType<Day>().LastOrDefault();
        pinned.Visibility = day is null ? Visibility.Collapsed : Visibility.Visible;
        if (day is not null && !day.Equals(pinned.Tag))
        {
            pinned.Child = DayHead(day, new Thickness(8, 10, 2, 6));
            pinned.Tag = day;
        }
    }

    public void Step(string id, int by)
    {
        var index = shown.FindIndex(x => x is Entry e && e.Card.Id == id);
        for (var i = index + by; i >= 0 && i < shown.Count; i += by)
        {
            if (shown[i] is Entry next)
            {
                Open(next.Card.Id);
                repeater.GetOrCreateElement(i).StartBringIntoView(new BringIntoViewOptions { AnimationDesired = false });
                repeater.UpdateLayout();
                rows.GetValueOrDefault(next.Card.Id)?.Focus();
                return;
            }
        }
    }

    // ---------- выделение ----------

    public void Pick(string id, bool range)
    {
        var order = Entries.Select(e => e.Card.Id).ToList();
        if (range && (anchor ?? Id) is { } from && order.Contains(from))
        {
            var (a, b) = (order.IndexOf(from), order.IndexOf(id));
            Picked.UnionWith(order[Math.Min(a, b)..(Math.Max(a, b) + 1)]);
        }
        else
        {
            if (!Picked.Remove(id))
            {
                Picked.Add(id);
            }

            anchor = id;
        }

        ShowPicked();
    }

    public void Unpick()
    {
        Picked.Clear();
        ShowPicked();
    }

    private void ShowPicked()
    {
        Tools();
        foreach (var row in rows.Values)
        {
            row.Refresh();
        }

        detail.Child = Picked.Count > 0 ? Many() : Meeting?.View;
    }

    private List<Card> Chosen => [.. cards.Where(c => Picked.Contains(c.Id))];

    private ScrollViewer Many()
    {
        var all = Chosen;
        var list = Ui.Column(8);
        foreach (var c in all)
        {
            list.Children.Add(Ui.Columns(10, "auto *", Ui.Text($"{Say.DayMonth(c.Start)}, {c.Start:HH:mm}", color: "text2", wrap: false), Ui.Text(c.Topic)));
        }

        var acts = new Acts(shell, this);
        return new ScrollViewer
        {
            Padding = new Thickness(32),
            Content = Ui.Column(20, Ui.Title($"{Say.Count(all.Count, "встреча", "встречи", "встреч")}, {Say.Length(all.Sum(c => c.Minutes))}"), list, Ui.Flow(
                Ui.Push("Копировать итоги", () => acts.Copy(all), Glyph.Copy, "accent"), Ui.Push("Экспорт…", () => acts.Export(all), Glyph.Export),
                Ui.Push("Повторить этап…", () => acts.Retry(all), Glyph.Refresh), Ui.Push("Удалить", () => acts.Trash(all), Glyph.Trash, "danger"))),
        };
    }

    /// <summary>Прячет встречи до удаления или возвращает их.</summary>
    public void Hide(IEnumerable<string> ids, bool on)
    {
        foreach (var id in ids)
        {
            if (on) hidden.Add(id); else hidden.Remove(id);
        }

        Picked.Clear();
        Tools();
        if (on && Id is not null && hidden.Contains(Id))
        {
            atMeeting = false;
            Fit();
        }

        Fill();
        detail.Child = Meeting?.View ?? detail.Child;
    }

    // ---------- полоса над списком ----------

    private void Tools()
    {
        tools.Tag = !Hub.Alive;
        if (Picked.Count > 0)
        {
            var all = Chosen;
            var acts = new Acts(shell, this);
            var count = Ui.Text($"Выбрано: {Picked.Count}", bold: true, wrap: false).With(t => t.VerticalAlignment = VerticalAlignment.Center);
            tools.Child = Ui.Columns(2, "auto * auto auto auto auto", Ui.Tool(Glyph.X, "Снять выделение", Unpick, size: 14), count,
                Ui.Tool(Glyph.Copy, "Копировать итоги", () => acts.Copy(all)), Ui.Tool(Glyph.Export, "Экспорт", () => acts.Export(all)),
                Ui.Tool(Glyph.Refresh, "Повторить этап", () => acts.Retry(all)), Ui.Tool(Glyph.Trash, "Удалить", () => acts.Trash(all)));
            return;
        }

        var apps = cards.Select(c => c.App ?? "-").Distinct().OrderBy(a => a == "-" ? "яяя" : Hub.AppName(a)).Select(a => (a, a == "-" ? "Записи вручную" : Hub.AppName(a)));
        var app = Ui.Pick("Программа", apps.Prepend(("", "Все программы")), App, id => { App = id; Fill(); });
        var state = Ui.Pick("Состояние", [("", "Любое состояние"), ("ok", "Готово"), ("busy", "В работе"), ("bad", "Нужна помощь")], State, id => { State = id; Fill(); });
        app.HorizontalAlignment = state.HorizontalAlignment = HorizontalAlignment.Stretch;
        app.Padding = state.Padding = new Thickness(10, 5, 0, 7);
        var row = Ui.Columns(8, "10* 11*", app, state);
        tools.Child = Hub.Alive ? row : Ui.Column(8, Ui.Bar("warn", "Reco не запущен", "Созвоны не записываются.", Ui.Push("Запустить", Start)), row);
    }

    private void Start() => shell.Try(async () =>
    {
        await Api.Run("start");
        await Task.Delay(700);
        await Hub.Refresh();
    });

    private StackPanel NothingFound()
    {
        var asked_ = Query.Length > 0;
        if (Person is { } person)
        {
            return Ui.Empty(Glyph.Search, asked_ ? $"По запросу «{Query}» ничего нет" : "Реплик нет", $"Искал только в репликах: {person}.", Ui.Push("Искать у всех", () => Only(null)));
        }

        return Ui.Empty(Glyph.Search, asked_ ? $"По запросу «{Query}» ничего нет" : "С такими фильтрами записей нет",
            asked_ ? "Поиск смотрит темы, участников, итоги и расшифровки. Попробуй часть слова: «смет» найдёт и «смета», и «сметы»." : "Выбери другую программу или состояние.",
            Ui.Push("Сбросить поиск и фильтры", Reset));
    }

    public void Reset()
    {
        (App, State, Query, Person, found) = ("", "", "", null, null);
        (search.Text, search.PlaceholderText) = ("", Anyone);
        Tools();
        Fill();
        Meeting?.Mark("", jump: false);
    }

    private StackPanel NoMeetings()
    {
        var apps = Hub.Settings.List("apps").Select(a => $"«{Hub.AppName(a.ToString())}»").ToList();
        return apps.Count == 0
            ? Ui.Empty(Glyph.Mic, "Записей пока нет", "Выбери программы для созвонов, и Reco будет писать их сам.", Ui.Push("Выбрать программы", () => shell.ShowSettings("apps"), look: "accent"), Ui.Push("Записать сейчас", RecordNow))
            : Ui.Empty(Glyph.Mic, "Записей пока нет", $"Reco ждёт созвон в программах {string.Join(", ", apps)}. Запись начнётся сама, когда программа займёт микрофон.",
                Ui.Push("Записать сейчас", RecordNow, look: "accent"), Ui.Push("Выбрать программы", () => shell.ShowSettings("apps")));
    }

    private void RecordNow() => shell.Try(async () =>
    {
        await Api.Ask("record");
        shell.Toast("Запись началась, она появится в списке");
    });

    // ---------- клавиши ----------

    public bool Escape()
    {
        if (Meeting?.Escape() == true)
        {
            return true;
        }

        if (Picked.Count > 0)
        {
            Unpick();
            return true;
        }

        if (Query.Length > 0)
        {
            search.Text = "";
            Find("");
            return true;
        }

        if (Person is not null)
        {
            Only(null);
            return true;
        }

        return false;
    }

    public bool Key(VirtualKey key, bool ctrl)
    {
        if (ctrl && key is VirtualKey.F or VirtualKey.E && ctrl)
        {
            search.Focus(FocusState.Keyboard);
            return true;
        }

        if (ctrl && key == VirtualKey.Space && Meeting is not null)
        {
            Meeting.Toggle();
            return true;
        }

        return false;
    }

    public void Type(string text)
    {
        search.Text = text;
        Find(text);
    }
}

/// <summary>Строка встречи.</summary>
public sealed class Row
{
    private readonly Records list;
    private readonly Button main;
    private readonly Grid view = new();
    private readonly Border back = new() { CornerRadius = new CornerRadius(4) };
    private readonly Border stripe = new() { Width = 3, Height = 16, CornerRadius = new CornerRadius(1.5), HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Top, Margin = new Thickness(0, 14, 0, 0) };
    private readonly CheckBox check;
    private readonly TextBlock time;
    private readonly Status status;
    private bool over, silent;

    public Entry Entry { get; }

    public UIElement View => view;

    public Row(Records list, Entry entry)
    {
        (this.list, Entry) = (list, entry);
        var c = entry.Card;
        time = Ui.Text(c.Start.ToString("HH:mm"), color: "text2", wrap: false);
        var length = c.Recording ? null : Ui.Text(Say.Length(c.Minutes), 12, "text2", wrap: false);
        var sub = Ui.Columns(6, "auto * auto", Ui.AppIcon(c.App, 16), Ui.Text(Say.People(c.People), 12, "text2", wrap: false).Mark(list.Query), length);
        sub.Margin = new Thickness(0, 3, 0, 0);
        status = new Status(quiet: true);
        status.View.Margin = new Thickness(0, 4, 0, 0);
        var text = Ui.Column(0, Ui.Text(c.Topic, color: c.Title is null ? "text2" : "text", lines: 2).Mark(list.Query), sub, status.View);
        main = new Button { Style = Ui.Flat, HorizontalContentAlignment = HorizontalAlignment.Stretch, HorizontalAlignment = HorizontalAlignment.Stretch, Padding = new Thickness(12, 9, 10, 10), Content = Ui.Columns(8, "44 *", time, text) };
        AutomationProperties.SetName(main, $"{c.Topic}, {Say.DayMonth(c.Start)}, {c.Start:HH:mm}");
        main.Click += (_, _) => Hub.Safely("открыть встречу", Click);
        main.KeyDown += OnKey;
        check = new CheckBox { MinWidth = 0, MinHeight = 0, Width = 20, Height = 20, Padding = new Thickness(0), HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Top, Margin = new Thickness(14, 9, 0, 0) };
        AutomationProperties.SetName(check, $"Выделить: {c.Topic}");
        check.Click += (_, _) => Hub.Safely("выделить встречу", () => list.Pick(c.Id, Shell.Held(VirtualKey.Shift)));
        check.GotFocus += (_, _) => Hub.Safely("выделить встречу", Refresh);
        check.LostFocus += (_, _) => Hub.Safely("выделить встречу", Refresh);
        view.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        view.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Grid.SetRowSpan(back, 2);
        view.Children.Add(back);
        view.Children.Add(main);
        view.Children.Add(stripe);
        view.Children.Add(check);
        if (Hits() is { } hits)
        {
            Grid.SetRow(hits, 1);
            view.Children.Add(hits);
        }

        view.PointerEntered += (_, _) => Hover(true);
        view.PointerExited += (_, _) => Hover(false);
        view.PointerCanceled += (_, _) => Hover(false);
        Refresh();
        status.Show(c);
    }

    private StackPanel? Hits()
    {
        if (Entry.Found is not { } found)
        {
            return null;
        }

        var panel = Ui.Column(0);
        panel.Margin = new Thickness(58, 0, 10, 8);
        void Add(string head, string text, int? line)
        {
            var words = Ui.Text(head + Say.Around(text, list.Query), 12, "text2", lines: 3).Mark(list.Query);
            var button = Ui.Plain(words, () => list.Open(Entry.Card.Id, line));
            (button.Padding, button.HorizontalContentAlignment, button.HorizontalAlignment) = (new Thickness(6, 3, 6, 3), HorizontalAlignment.Left, HorizontalAlignment.Stretch);
            panel.Children.Add(button);
        }

        var hits = found.List("hits").Take(2).ToList();
        foreach (var h in hits)
        {
            Add($"{Say.Clock(h.Num("start") / 1000)} {h.Str("name")}: ", h.Str("text") ?? "", (int)h.Num("i"));
        }

        var more = (int)found.Num("total") - hits.Count;
        if (more > 0)
        {
            panel.Children.Add(Ui.Text($"и ещё {Say.Count(more, "место", "места", "мест")} в расшифровке", 12, "text3").With(t => t.Margin = new Thickness(6, 2, 0, 0)));
        }

        if (hits.Count == 0 && found.List("summary").FirstOrDefault() is { } line)
        {
            Add("В итогах: ", line.ToString(), null);
        }

        return panel.Children.Count > 0 ? panel : null;
    }

    private void Hover(bool on) => Hub.Safely("строка", () =>
    {
        over = on;
        Refresh();
    });

    private void Click()
    {
        var (ctrl, shift) = (Shell.Held(VirtualKey.Control), Shell.Held(VirtualKey.Shift));
        if (ctrl || shift || list.Picked.Count > 0)
        {
            list.Pick(Entry.Card.Id, shift);
        }
        else
        {
            list.Open(Entry.Card.Id);
        }
    }

    private void OnKey(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key is VirtualKey.Down or VirtualKey.Up)
        {
            e.Handled = true;
            Hub.Safely("стрелки", () => list.Step(Entry.Card.Id, e.Key == VirtualKey.Down ? 1 : -1));
        }
    }

    public void Focus() => main.Focus(FocusState.Keyboard);

    public void Tick() => status.Show(Entry.Card);

    public void Refresh()
    {
        if (silent)
        {
            return;
        }

        silent = true;
        var (picked, some) = (list.Picked.Contains(Entry.Card.Id), list.Picked.Count > 0);
        var on = !some && list.Id == Entry.Card.Id;
        back.Background = picked ? Paint.Of("soft") : on ? Paint.Of("selected") : null;
        stripe.Background = on ? Paint.Of("accent") : null;
        var box = over || some || check.FocusState == FocusState.Keyboard;
        check.IsChecked = picked;
        check.Opacity = box ? 1 : 0;
        time.Opacity = box ? 0 : 1;
        silent = false;
    }
}

/// <summary>Что со встречей: пишется, расшифровывается, ждёт, не получилось.</summary>
public sealed class Status
{
    private readonly bool quiet;
    private readonly TextBlock words = Ui.Text("", 12, "text2", wrap: false);
    private readonly StackPanel row;
    private (Look, bool)? look;

    public Border View { get; } = new() { Visibility = Visibility.Collapsed };

    public Status(bool quiet)
    {
        this.quiet = quiet;
        View.Child = row = Ui.Row(6, new Border(), words);
    }

    public void Show(Card c)
    {
        var now = c.Look;
        var closing = now == Look.Recording && Closing.On(Call(c.Id));
        if ((now, closing) != look)
        {
            look = (now, closing);
            var (sign, color) = closing ? (Over(), "text2") : Sign(now, c);
            words.Foreground = Paint.Of(color);
            // слова остаются на месте: переставить их в новый ряд WinUI даёт не всегда
            sign.VerticalAlignment = VerticalAlignment.Center;
            row.Children.RemoveAt(0);
            row.Children.Insert(0, sign);
            View.Visibility = now == Look.Ready && quiet ? Visibility.Collapsed : Visibility.Visible;
        }

        var text = closing ? $"Закрою через {Closing.Left(Call(c.Id))}" : Say_(now, c);
        if (words.Text != text)
        {
            words.Text = text;
        }
    }

    private static (FrameworkElement, string) Sign(Look look, Card c) => look switch
    {
        Look.Recording => (Dot(), "rec"),
        Look.Working => (Ui.Ring(14), "text2"),
        Look.Waiting => (Ui.Icon(Glyph.History, 14, "text3"), "text2"),
        Look.Later => (Ui.Icon(c.Trouble.Str("kind") == "offline" ? Glyph.Wifi : Glyph.History, 14, "caution"), "caution"),
        Look.Broken => (Ui.Icon(Glyph.Error, 14, "critical"), "critical"),
        _ => (Ui.Icon(Glyph.Check, 12, "success"), "success"),
    };

    public static Border Dot() => new() { Width = 8, Height = 8, CornerRadius = new CornerRadius(4), Background = Paint.Of("rec") };

    /// <summary>Созвон закончился, запись вот-вот закроется.</summary>
    public static Border Over() => new() { Width = 8, Height = 8, CornerRadius = new CornerRadius(4), BorderThickness = new Thickness(2), BorderBrush = Paint.Of("text3") };

    private static string Say_(Look look, Card c)
    {
        var summary = c.Trouble.Str("stage") == "summary";
        return look switch
        {
            Look.Recording => $"Пишется {Say.Clock(Call(c.Id).Num("seconds"))}",
            Look.Working => Stage(),
            // во время созвона Reco не расшифровывает, а итоги готовит
            Look.Waiting when (!c.Text || c.Again == "text") && Hub.State.List("calls").Any() => "Начну после созвона",
            Look.Waiting => c.Text ? "Ждёт итогов" : "Ждёт расшифровки",
            Look.Later => c.Trouble.Str("kind") == "offline" ? "Итоги ждут сеть" : $"{(summary ? "Итоги" : "Расшифровка")}: повторю в {Say.At(c.Trouble.Num("next"))}",
            Look.Broken => summary ? "Итоги не готовы" : "Не расшифрована",
            _ => c.Text ? c.Summary ? "Итоги готовы" : "Расшифровка готова" : "Записана",
        };
    }

    public static string Stage()
    {
        var (what, part) = (Hub.Now.Str("what") switch { "summary" => "Готовлю итоги", "voices" => "Узнаю голоса", _ => "Расшифровка" }, Hub.Now.Num("part"));
        return part > 0 ? $"{what} {part * 100:0} %" : what;
    }

    /// <summary>Идущая запись этой встречи.</summary>
    public static JsonNode? Call(string id) => Hub.State.List("calls").FirstOrDefault(c => c.Str("folder") == id);
}
