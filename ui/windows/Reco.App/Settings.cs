using System.Text.Json.Nodes;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Storage.Pickers;

namespace Reco.App;

/// <summary>Карточка настройки: значок, название, пояснение, управление справа и подробности ниже.</summary>
public sealed partial class Setting : Grid
{
    private readonly FrameworkElement? control;

    /// <summary>В узком окне широкое управление уходит под текст.</summary>
    public bool Folds { get; init; } = true;

    public Setting(FrameworkElement? sign, string name, string? about, FrameworkElement? control, UIElement? sub = null, bool card = true)
    {
        this.control = control;
        MinHeight = 64;
        Padding = new Thickness(16, 12, 16, 12);
        ColumnSpacing = 16;
        foreach (var w in new[] { sign is null ? new GridLength(0) : GridLength.Auto, new GridLength(1, GridUnitType.Star), GridLength.Auto })
        {
            ColumnDefinitions.Add(new ColumnDefinition { Width = w });
        }

        for (var i = 0; i < 3; i++)
        {
            RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        }

        if (sign is not null)
        {
            sign.VerticalAlignment = VerticalAlignment.Center;
            Children.Add(sign);
        }

        Words = Ui.Column(2, Ui.Text(name), about is null ? null : Ui.Text(about, 12, "text2"));
        Words.VerticalAlignment = VerticalAlignment.Center;
        SetColumn(Words, 1);
        Children.Add(Words);
        if (control is not null)
        {
            control.VerticalAlignment = VerticalAlignment.Center;
            SetColumn(control, 2);
            Children.Add(control);
        }

        if (sub is FrameworkElement below)
        {
            below.Margin = new Thickness(0, 12, 0, 0);
            SetRow(below, 2);
            SetColumn(below, 1);
            SetColumnSpan(below, 2);
            Children.Add(below);
        }

        if (card)
        {
            (Background, BorderBrush, BorderThickness, CornerRadius) = (Paint.Of("card"), Paint.Of("stroke"), new Thickness(1), new CornerRadius(4));
        }

        SizeChanged += (_, e) => Hub.Safely("настройка", () => Fold(e.NewSize.Width < 560));
    }

    public StackPanel Words { get; }

    private void Fold(bool on)
    {
        if (control is not null && Folds)
        {
            SetRow(control, on ? 1 : 0);
            SetColumn(control, on ? 1 : 2);
            SetColumnSpan(control, on ? 2 : 1);
            control.Margin = new Thickness(0, on ? 8 : 0, 0, 0);
            control.HorizontalAlignment = on ? HorizontalAlignment.Left : HorizontalAlignment.Right;
        }
    }

    public static Setting Of(string glyph, string name, string? about, FrameworkElement? control, UIElement? sub = null, bool folds = true) =>
        new(Ui.Icon(glyph, 18), name, about, control, sub) { Folds = folds };
}

/// <summary>Настройки. Макет prototype/ui/settings.html.</summary>
public sealed partial class SettingsPage : IPage
{
    public static readonly (string Id, string Glyph, string Name)[] Sections =
    [
        ("apps", Glyph.Pc, "Программы"), ("sound", Glyph.Mic, "Звук"), ("live", Glyph.Talk, "Живой текст"), ("text", Glyph.Text, "Расшифровка и итоги"), ("voices", Glyph.People, "Голоса"),
        ("calendar", Glyph.Calendar, "Календари"), ("keep", Glyph.Disk, "Хранение"), ("hooks", Glyph.Code, "Хуки"),
        ("updates", Glyph.Refresh, "Обновления"),
    ];

    private readonly Shell shell;
    private readonly Grid view = new();
    private readonly StackPanel nav = new() { Spacing = 4, Padding = new Thickness(4) };
    private readonly Border pick = new() { Padding = new Thickness(16, 4, 16, 12), Visibility = Visibility.Collapsed };
    private readonly ScrollViewer scroll = new() { HorizontalScrollMode = ScrollMode.Disabled };
    private readonly Border content;
    private readonly Beat watch;
    private readonly Dictionary<string, Checked> checks = [];
    private readonly List<Action> live = [];
    private StackPanel body = new();
    private bool narrow, template, tested, left;
    /// <summary>Что было известно о Reco, когда раздел рисовали без настроек.</summary>
    private bool? blind;
    private int turn;
    /// <summary>Последний ответ о моделях: с ним страница при перерисовке сразу полной высоты и не прыгает.</summary>
    private JsonNode? known;
    /// <summary>Раздел открыли ради итогов: к ним надо прокрутить, когда станет известна высота списка моделей.</summary>
    private bool toSummary;
    private TextBlock? summaryHead;

    public string Section { get; private set; }

    public FrameworkElement View => view;

    public string Caption => "Reco: настройки";

    public SettingsPage(Shell shell, string? section)
    {
        this.shell = shell;
        Section = section == "summary" ? "text" : Sections.Any(s => s.Id == section) ? section! : "apps";
        content = new Border { Child = scroll, Background = Paint.Of("layer"), BorderBrush = Paint.Of("stroke"), BorderThickness = new Thickness(1, 1, 0, 0), CornerRadius = new CornerRadius(8, 0, 0, 0) };
        view.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(248) });
        view.ColumnDefinitions.Add(new ColumnDefinition());
        view.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        view.RowDefinitions.Add(new RowDefinition());
        Grid.SetRowSpan(nav, 2);
        Grid.SetColumnSpan(pick, 2);
        Grid.SetRow(content, 1);
        Grid.SetColumn(content, 1);
        view.Children.Add(nav);
        view.Children.Add(pick);
        view.Children.Add(content);
        view.SizeChanged += (_, _) => Hub.Safely("настройки", Fit);
        watch = new Beat(100, () => Hub.Safely("настройки", () =>
        {
            foreach (var act in live)
            {
                act();
            }
        }));
        Go(Section);
        toSummary = section == "summary";
    }

    public void Enter() => Hub.Ticked += Learn;

    /// <summary>Окно, открытое сразу на настройках, рисует их раньше первого ответа Reco.</summary>
    private void Learn()
    {
        if (blind is { } alive && (Hub.Settings is not null || alive != Hub.Alive))
        {
            Draw();
        }
    }

    public void Leave()
    {
        // проверка звука могла ещё играть
        left = true;
        Hub.Ticked -= Learn;
        watch.Drop();
        replies?.Drop();
        Api.Call("close");
    }

    public void Go(string section)
    {
        (Section, Person) = (section, null);
        turn++;
        toSummary = false;
        checks.Clear();
        (template, tested) = (false, false);
        nav.Children.Clear();
        foreach (var (id, glyph, name) in Sections)
        {
            var on = id == section;
            var line = new Border { Width = 3, Height = 16, CornerRadius = new CornerRadius(1.5), Background = on ? Paint.Of("accent") : null };
            var button = Ui.Plain(Ui.Columns(12, "3 16 *", line, Ui.Icon(glyph), Ui.Text(name, wrap: false)), () => Go(id));
            (button.HorizontalAlignment, button.HorizontalContentAlignment, button.Height, button.Padding) = (HorizontalAlignment.Stretch, HorizontalAlignment.Stretch, 40, new Thickness(0, 0, 12, 0));
            button.Background = on ? Paint.Of("selected") : new Microsoft.UI.Xaml.Media.SolidColorBrush(Microsoft.UI.Colors.Transparent);
            nav.Children.Add(button.Named(name));
        }

        pick.Child = Ui.Pick("Раздел", Sections.Select(s => (s.Id, s.Name)), section, Go).With(b => b.HorizontalAlignment = HorizontalAlignment.Stretch);
        Draw();
        scroll.ChangeView(null, 0, null, true);
    }

    private void Fit()
    {
        var now = view.ActualWidth < 860;
        if (now == narrow && body.Padding.Top > 0)
        {
            return;
        }

        narrow = now;
        nav.Visibility = narrow ? Visibility.Collapsed : Visibility.Visible;
        pick.Visibility = narrow ? Visibility.Visible : Visibility.Collapsed;
        view.ColumnDefinitions[0].Width = new GridLength(narrow ? 0 : 248);
        content.CornerRadius = new CornerRadius(narrow ? 0 : 8, 0, 0, 0);
        body.Padding = narrow ? new Thickness(16, 16, 16, 40) : new Thickness(36, 24, 36, 56);
    }

    private void Draw()
    {
        if (left)
        {
            return;
        }

        Hush();
        replies?.Drop();
        replies = null;
        live.Clear();
        watch.Stop();
        body = new StackPanel { Spacing = 4, Padding = narrow ? new Thickness(16, 16, 16, 40) : new Thickness(36, 24, 36, 56) };
        scroll.Content = Ui.Page(body, 860);
        if (Person is null || Hub.Settings is null)
        {
            Add(Ui.Title(Sections.First(s => s.Id == Section).Name).With(t => t.Margin = new Thickness(0, 0, 0, 8)));
        }

        blind = Hub.Settings is null ? Hub.Alive : null;
        if (blind == true)
        {
            // ответа ещё не было, он придёт через миг
            return;
        }

        if (Hub.Settings is null)
        {
            Add(Ui.Bar("warn", "Reco не запущен", "Настройки меняет он.", Ui.Push("Запустить", () => shell.Try(async () =>
            {
                await Api.Run("start");
                await Task.Delay(800);
                await Hub.Refresh();
                Draw();
            }))));
            return;
        }

        switch (Section)
        {
            case "apps": Apps(); break;
            case "sound": Sound(); break;
            case "live": LiveText(); break;
            case "text": Texts(); Summary(); break;
            case "voices": Voices(); break;
            case "calendar": Calendars(); break;
            case "keep": Keep(); break;
            case "updates": Versions(); break;
            default: Hooks(); break;
        }

        if (live.Count > 0)
        {
            watch.Start();
        }
    }

    private void Add(UIElement item) => body.Children.Add(item);

    private static TextBlock Note(string text) => Ui.Text(text, color: "text2").With(t => t.Margin = new Thickness(0, 0, 0, 8));

    private void Set(string key, JsonNode? value, bool draw = false, string? said = null) => shell.Try(async () =>
    {
        await Hub.Set((key, value));
        if (draw)
        {
            Draw();
        }

        if (said is not null)
        {
            shell.Toast(said);
        }
    });

    private static StackPanel Number(string key, string unit, double most, Action<int> act, double? now = null)
    {
        var box = new NumberBox { Value = now ?? Hub.Settings.Num(key), Minimum = 0, Maximum = most, Width = 80, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Hidden }.Named(unit);
        box.ValueChanged += (_, e) => Hub.Safely("число", () =>
        {
            if (!double.IsNaN(e.NewValue) && (int)e.NewValue != (int)Hub.Settings.Num(key))
            {
                act((int)e.NewValue);
            }
        });
        return Ui.Row(8, box, Ui.Text(unit, color: "text2", wrap: false));
    }

    private static Border Group(IEnumerable<UIElement> items)
    {
        var list = Ui.Column(0);
        foreach (var item in items)
        {
            if (list.Children.Count > 0)
            {
                list.Children.Add(new Border { Height = 1, Background = Paint.Of("divider") });
            }

            list.Children.Add(item);
        }

        return Ui.Box(list);
    }

    // ---------- обновления ----------

    private void Versions()
    {
        var card = new Border();
        var seen = "";
        ProgressBar? bar = null;
        TextBlock? percent = null;
        Button Go(string text) => Ui.Push(text, () => shell.Try(Updates.Install), look: "accent");
        void Fill()
        {
            var now = Updates.Now;
            var asking = now.Is("asking");
            var about = Updates.Look switch
            {
                "offer" => $"Есть версия {Updates.Version}, {now.Num("mb"):0} МБ",
                "ready" => $"Есть версия {Updates.Version}, уже скачана",
                "downloading" => $"Скачивается версия {Updates.Version}, {now.Num("mb"):0} МБ",
                "waiting" => $"Версия {Updates.Version} поставится сама, когда закончатся запись и обработка",
                "installing" => $"Ставится версия {Updates.Version}, окно откроется снова",
                "failed" => $"Есть версия {Updates.Version}",
                _ => Checked(now),
            };
            var next = $"{Updates.Shape} {about} {now.Str("code")} {asking}";
            if (next != seen)
            {
                (seen, bar, percent) = (next, null, null);
                FrameworkElement? act = null, sub = null;
                switch (Updates.Look)
                {
                    case "offer":
                        act = Go("Скачать и обновить");
                        break;
                    case "ready":
                        act = Go("Обновить");
                        break;
                    case "downloading":
                        act = percent = Ui.Text("", color: "text2", wrap: false);
                        sub = bar = new ProgressBar { Maximum = 100 };
                        break;
                    case "installing":
                        act = Ui.Ring();
                        break;
                    case "failed":
                        act = Go("Обновить ещё раз");
                        sub = now.Str("code") == "broken" ? Ui.Bar("err", $"Версия {Updates.Version} не запустилась", "Работает прежняя, записи на месте.")
                            : Ui.Bar("err", "Обновить не получилось", now.Str("why") ?? "");
                        break;
                    case "none" when now.Is("on"):
                        act = Ui.Push(asking ? "Проверяю…" : "Проверить сейчас", () => shell.Try(Updates.Check)).With(b => b.IsEnabled = !asking);
                        break;
                }

                card.Child = Setting.Of(Glyph.Refresh, $"Reco {now.Str("running")}".TrimEnd(), about, act, sub);
            }

            if (bar is not null && percent is not null)
            {
                (bar.Value, percent.Text) = (now.Num("part") * 100, Updates.Percent);
            }
        }

        live.Add(Fill);
        Fill();
        Add(card);
        Add(Setting.Of(Glyph.Download, "Скачивать обновления сами", "Ставятся по твоему нажатию. Лимитную сеть Reco сам не тратит",
            Ui.Switch("Скачивать обновления сами", Hub.Settings.Is("update_auto"), on => Set("update_auto", on)), folds: false));
        Add(Setting.Of(Glyph.History, "Проверять обновления", null,
            Ui.Pick("Проверять обновления", [("hour", "Раз в час"), ("day", "Раз в день"), ("week", "Раз в неделю")], Hub.Settings.Str("update_every"), id => Set("update_every", id))));
    }

    private static string Checked(JsonNode? now)
    {
        if (now is null)
        {
            return "Reco не запущен";
        }

        if (!now.Is("on"))
        {
            return "Эта копия поставлена без установщика и сама не обновляется";
        }

        var at = now.Num("checked") / 1000;
        var when = DateTimeOffset.UtcNow.ToUnixTimeSeconds() - at is >= 0 and < 60 ? "только что" : Used(at);
        return now.Is("missed") ? "Сервер обновлений не ответил" + (at > 0 ? $", последний ответ был {when}" : "")
            : at > 0 ? $"Новых версий нет, проверено {when}" : "Новую версию ещё не искал";
    }

    // ---------- программы ----------

    public sealed record Program_(string Exe, string Name, string? Path, double Used);

    /// <summary>Отмеченные программы и те, что занимали микрофон: отмеченные сначала.</summary>
    public static async Task<List<Program_>> Known(IReadOnlyCollection<string> chosen)
    {
        var all = (await Api.Run("history")).Items().Select(p => new Program_(p.Str("exe")!, p.Str("name") ?? Hub.AppName(p.Str("exe")), p.Str("path"), p.Num("used"))).ToList();
        foreach (var exe in chosen.Where(exe => all.All(p => !Same(p.Exe, exe))))
        {
            all.Add(new Program_(exe, Hub.AppName(exe), Hub.AppPath(exe), 0));
        }

        return [.. all.DistinctBy(p => p.Exe.ToLowerInvariant()).OrderByDescending(p => chosen.Any(c => Same(c, p.Exe))).ThenByDescending(p => p.Used)];
    }

    public static bool Same(string a, string b) => string.Equals(a, b, StringComparison.OrdinalIgnoreCase);

    public static string Used(double unix) => unix <= 0 ? "неизвестно когда" : DateTimeOffset.FromUnixTimeSeconds((long)unix).LocalDateTime is var at && at.Date == DateTime.Today
        ? $"сегодня в {at:HH:mm}" : at.Date == DateTime.Today.AddDays(-1) ? $"вчера в {at:HH:mm}" : Say.DayMonth(at);

    private static List<string> Chosen => [.. Hub.Settings.List("apps").Select(a => a.ToString())];

    private static JsonArray Array(IEnumerable<string> all) => [.. all.Select(a => (JsonNode)a)];

    private void Apps()
    {
        Add(Note("Записывается каждый разговор в отмеченных программах, со встречей в календаре или без неё."));
        var list = new Border();
        Add(list);
        var now = turn;
        shell.Try(async () =>
        {
            var all = await Known(Chosen);
            if (now != turn)
            {
                return;
            }

            list.Child = all.Count == 0 ? Ui.Empty(Glyph.Mic, null, "Windows пока не помнит, кто занимал микрофон. Добавь программу сам.") : Group(all.Take(14).Select(p =>
                new Setting(Ui.AppIcon(p.Exe, 28, p.Path), p.Name, $"{p.Exe}. Микрофон: {Used(p.Used)}", Ui.Switch(p.Name, Chosen.Any(c => Same(c, p.Exe)), on =>
                    Set("apps", Array(on ? Chosen.Append(p.Exe) : Chosen.Where(c => !Same(c, p.Exe))))), card: false) { Folds = false }));
        });
        Add(Ui.Push("Добавить программу…", () => shell.Try(async () =>
        {
            if (await Choose(shell) is { } p)
            {
                Hub.Remember(p.Exe, p.Name, p.Path!);
                await Hub.Set(("apps", Array(Chosen.Append(p.Exe).Distinct(StringComparer.OrdinalIgnoreCase))));
                Draw();
            }
        }), Glyph.Add).With(b => b.Margin = new Thickness(0, 4, 0, 0)));
        Add(Ui.Head("Начало и конец записи"));
        Add(Setting.Of(Glyph.History, "Конец разговора", "Программа отпустила микрофон, и её звук молчит дольше этого времени", Number("tail_seconds", "секунд", 600, n => Set("tail_seconds", n))));
        Add(Setting.Of(Glyph.Trash, "Не хранить короткие записи", "Случайные звонки и пробные подключения", Number("min_seconds", "секунд", 600, n => Set("min_seconds", n))));
        Add(Setting.Of(Glyph.Edit, "Виджет в панели задач", "Слева у края: ждёт созвон, во время записи показывает имя встречи, время и паузу. При показе экрана собеседники его не видят", Ui.Switch("Виджет в панели задач", Hub.Settings.Is("widget"), on => Set("widget", on)), folds: false));
        Add(Setting.Of(Glyph.Pc, "Запускать вместе с Windows", null, Ui.Switch("Запускать вместе с Windows", Hub.Settings.Is("autostart"), on => Set("autostart", on)), folds: false));
    }

    /// <summary>Выбор из установленных программ.</summary>
    public static async Task<Program_?> Choose(Shell shell)
    {
        var all = (await Api.Run("programs")).Items().Select(p => new Program_(Path.GetFileName(p.Str("path")!), p.Str("name")!, p.Str("path"), 0)).ToList();
        var list = new ListView { Height = 340, SelectionMode = ListViewSelectionMode.Single };
        var shown = all;
        void Fill(string words)
        {
            shown = [.. all.Where(p => Say.Fold(p.Name).Contains(Say.Fold(words.Trim())) || p.Exe.Contains(words.Trim(), StringComparison.OrdinalIgnoreCase))];
            list.Items.Clear();
            foreach (var p in shown.Take(300))
            {
                list.Items.Add(Ui.Columns(12, "24 *", Ui.AppIcon(p.Exe, 24, p.Path), Ui.Column(0, Ui.Text(p.Name, wrap: false), Ui.Text(p.Exe, 12, "text2", wrap: false))).With(g => g.Margin = new Thickness(0, 6, 0, 6)));
            }
        }

        var search = new TextBox { PlaceholderText = "Название программы" };
        search.TextChanged += (_, _) => Hub.Safely("программы", () => Fill(search.Text));
        Fill("");
        var body = Ui.Column(8, search, list);
        body.Width = 420;
        return await shell.Dialog("Добавить программу", body, "Добавить") && list.SelectedIndex >= 0 ? shown[list.SelectedIndex] : null;
    }

    // ---------- звук ----------

    private void Sound()
    {
        var mic = new Border();
        Add(Setting.Of(Glyph.Mic, "Микрофон", "При смене гарнитуры запись продолжится с новым устройством", mic));
        shell.Try(async () =>
        {
            var all = (await Api.Run("mics")).Items().Select(m => (m.Str("id")!, m.Str("name")!)).ToList();
            var own = Hub.Settings.Str("mic");
            if (own is not null && all.All(m => m.Item1 != own))
            {
                all.Add((own, "Выбранный микрофон отключён"));
            }

            mic.Child = Ui.Pick("Микрофон", all.Prepend(("", "Тот же, что в программе")), own ?? "", id => Set("mic", id.Length > 0 ? id : null)).With(b => b.MaxWidth = 320);
        });
        Add(Setting.Of(Glyph.Volume, "Звонок", "Музыка и уведомления в запись не попадают. Если программа не отдаёт звук, Reco сам перейдёт на звук всего устройства",
            Ui.Pick("Звонок", [("app", "Только из программы"), ("all", "Всё, что слышно")], Hub.Settings.Str("capture"), v => Set("capture", v))));
        Add(Test());
        var high = Hub.Settings.Str("quality") == "high";
        Add(Setting.Of(Glyph.Disk, "Качество", "Opus, две дорожки", Ui.Pick("Качество", [("normal", "Обычное, около 30 МБ за час"), ("high", "Высокое, около 60 МБ за час")], high ? "high" : "normal", v => Set("quality", v))));
    }

    private Setting Test()
    {
        var button = Ui.Push("Проверить", () => { });
        var below = new Border { Visibility = Visibility.Collapsed };
        var running = false;
        var bars = new Border[2];
        UIElement Bars()
        {
            var both = Ui.Column(10);
            foreach (var (i, glyph, name, color) in new[] { (0, Glyph.Mic, "Микрофон", "me"), (1, Glyph.Volume, "Звонок", "s2") })
            {
                bars[i] = new Border { CornerRadius = new CornerRadius(2), Background = Paint.Of(color), HorizontalAlignment = HorizontalAlignment.Left };
                both.Children.Add(Ui.Columns(8, "14 76 *", Ui.Icon(glyph, 14, "text2"), Ui.Text(name, wrap: false), new Border { Height = 4, CornerRadius = new CornerRadius(2), Background = Paint.Of("track"), Child = bars[i], VerticalAlignment = VerticalAlignment.Center }));
            }

            both.Children.Add(Ui.Text("Скажи что-нибудь и включи любой звук.", 12, "text2"));
            return both;
        }

        button.Click += (_, _) => Hub.Safely("проверка звука", () =>
        {
            if (running)
            {
                return;
            }

            Api.Call("test_start", ("mic", Hub.Settings.Str("mic")));
            (running, tested) = (true, false);
            button.Content = "Слушаю…";
            below.Fill(Bars());
        });
        live.Add(() =>
        {
            if (!running)
            {
                return;
            }

            var test = Api.Call("test");
            if (test.Is("running"))
            {
                foreach (var (level, i) in test.List("levels").Select((l, i) => (Json.Of(l), i)))
                {
                    var width = bars[i].Parent.As<FrameworkElement>().ActualWidth;
                    bars[i].Width = width * Track.Loud(level);
                }

                return;
            }

            (running, tested) = (false, true);
            button.Content = "Проверить ещё раз";
            var heard = test.List("heard").Select(h => h.GetValue<bool>()).ToList();
            var listen = Ui.Push("Прослушать", () => Api.Call("test_play"), Glyph.Play);
            below.Fill(test.Str("error") is { } error ? Ui.Bar("err", "Проверка не удалась", Say.Cap(error) + ".")
                : heard is [true, true] ? Ui.Bar("ok", null, "Слышно обе дорожки: и микрофон, и звонок.", listen)
                : heard is [true, false] ? Ui.Bar("warn", null, "Микрофон слышно. Звука на устройстве вывода не было: включи что-нибудь и проверь ещё раз.", listen)
                : heard is [false, true] ? Ui.Bar("warn", "Микрофон молчит", "Проверь, что он включён и выбран правильно.", listen)
                : Ui.Bar("warn", "Тишина на обеих дорожках", "Скажи что-нибудь, включи звук и проверь ещё раз."));
        });
        return Setting.Of(Glyph.Headphones, "Проверка звука", "Пять секунд с обеих дорожек. Звук остаётся в памяти и в файлы не попадает", button, below);
    }

    // ---------- расшифровка и итоги ----------

    private void Texts()
    {
        Add(Ui.Head("Расшифровка").With(t => t.Margin = new Thickness(0, 4, 0, 0)));
        Add(Note("Модель работает на этом ПК, звук никуда не отправляется."));
        var list = Ui.Column(4);
        Add(list);
        void Show(JsonNode all)
        {
            list.Children.Clear();
            foreach (var m in all.List("text"))
            {
                list.Children.Add(Model(m, all));
            }
        }

        if (known is not null)
        {
            Show(known);
        }

        var seen = "";
        async void Fill()
        {
            var now = turn;
            try
            {
                var all = await Api.Run("models");
                if (now != turn)
                {
                    return;
                }

                known = all!;
                Show(known);
            }
            catch (Exception e)
            {
                Hub.Fault("модели", e);
            }

            if (toSummary && now == turn && !left)
            {
                toSummary = false;
                Hub.Safely("прокрутка к итогам", ScrollToSummary);
            }
        }

        live.Add(() =>
        {
            var fetch = Hub.Work?["fetch"];
            var now = $"{fetch?["ids"]?.ToJsonString()} {fetch?["failed"]?.ToJsonString()} {Hub.Settings.Str("model")} {Hub.Settings.Is("voices")}";
            if (now != seen)
            {
                seen = now;
                Fill();
            }
        });
        Add(Setting.Of(Glyph.Text, "Расшифровывать после созвона", "Если выключить, встречи только записываются", Ui.Switch("Расшифровывать после созвона", Hub.Settings.Is("process"), on => Set("process", on)), folds: false));
        var name = new TextBox { Text = Hub.Settings.Str("user_name") ?? "", PlaceholderText = "Я", Width = 220 }.Named("Как подписать твои реплики");
        name.LostFocus += (_, _) => Hub.Safely("имя", () =>
        {
            if (name.Text.Trim() != (Hub.Settings.Str("user_name") ?? ""))
            {
                Set("user_name", name.Text.Trim() is { Length: > 0 } text ? text : null);
            }
        });
        Add(Setting.Of(Glyph.Person, "Как подписать твои реплики", "Имя попадёт в новые расшифровки и итоги", name));
    }

    private Setting Model(JsonNode m, JsonNode all)
    {
        var id = m.Str("id")!;
        var (ready, on) = (m.Is("ready"), Hub.Settings.Str("model") == id);
        var fetch = Hub.Work?["fetch"];
        var queued = fetch.List("ids").Select(i => i.ToString()).ToList();
        // вместе с моделью текста нужны поиск речи и голоса, а без узнавания голосов расшифровка идёт
        var needed = new[] { m, all["speech"], Hub.Settings.Is("voices") ? all["voices"] : null }.OfType<JsonNode>().ToList();
        var parts = needed.Concat(new[] { Hub.Settings.Is("voices") && Hub.Settings.Is("know") ? all["people"] : null }.OfType<JsonNode>()).ToList();
        var loading = queued.Contains(id) || (on && ready && queued.Any(q => needed.Any(p => p.Str("id") == q)));
        var lacking = parts.Where(p => !p.Is("ready")).Sum(p => p.Num("bytes") - p.Num("half"));
        var half = m.Num("half");
        UIElement? sub = null;
        FrameworkElement act;
        if (loading)
        {
            var bar = new ProgressBar { Maximum = 100 };
            var said = Ui.Text("", 12, "text2", wrap: false);
            live.Add(() =>
            {
                var (now, part) = (Hub.Work?["fetch"].List("ids").FirstOrDefault()?.ToString(), Hub.Work?["fetch"].Num("part") ?? 0);
                var one = parts.Find(p => p.Str("id") == now);
                bar.Value = part * 100;
                said.Text = one is null ? "Ждёт очереди" : $"{one.Str("name")}: {part * one.Num("bytes") / 1e6:0} из {Say.Size(one.Num("bytes"))}";
            });
            sub = Ui.Column(6, said, bar);
            act = Ui.Push("Остановить", () => Do("cancel"));
        }
        else if (!ready || (on && needed.Any(p => !p.Is("ready"))))
        {
            act = Ui.Push(half > 0 && !ready ? "Докачать" : "Скачать", () => Do("fetch", ("ids", new JsonArray(id))), Glyph.Download);
            if (fetch?["failed"] is JsonArray { Count: 2 } failed && parts.Any(p => p.Str("id") == failed[0]!.ToString()))
            {
                sub = Ui.Bar("err", "Скачивание оборвалось", $"{Say.Cap(failed[1]!.ToString())}. Уже скачанное сохранено, начинать заново не нужно.");
            }
        }
        else if (on)
        {
            act = Ui.Row(6, Ui.Icon(Glyph.Check, 14, "text2"), Ui.Text("Выбрана", color: "text2", wrap: false));
        }
        else
        {
            act = Ui.Row(4, Ui.Push("Выбрать", () => Set("model", id, said: $"Новые встречи расшифрует {m.Str("name")}")), Ui.Tool(Glyph.Trash, "Удалить модель", () => shell.Try(async () =>
            {
                await Api.Ask("forget_model", ("id", id));
                Draw();
                shell.Toast("Модель удалена с диска");
            })));
        }

        var row = Setting.Of(Glyph.Text, m.Str("name")!, m.Str("about"), act, sub);
        row.Words.Children.Add(Ui.Text(ready ? $"Скачана, {Say.Size(m.Num("bytes"))}" : $"{Say.Size(m.Num("bytes"))}{(lacking > m.Num("bytes") ? $", вместе с поиском речи и голосами {Say.Size(lacking)}" : "")}", 12, "text3"));
        if (on)
        {
            row.BorderBrush = Paint.Of("accent");
        }

        return row;
    }

    private void Do(string what, params (string, JsonNode?)[] args) => shell.Try(async () =>
    {
        await Api.Ask(what, args);
        await Hub.Refresh();
    });

    private void ScrollToSummary()
    {
        if (summaryHead is not null)
        {
            scroll.UpdateLayout();
            var top = summaryHead.TransformToVisual(body).TransformPoint(default).Y;
            scroll.ChangeView(null, Math.Max(0, top - 16), null, true);
        }
    }

    private void Summary()
    {
        summaryHead = Ui.Head("Итоги").With(t => t.Margin = new Thickness(0, 28, 0, 0));
        Add(summaryHead);
        Add(Note("Языковая модель читает готовую расшифровку и пишет итоги встречи."));
        Add(ServiceTile.Pair(Service("summary"), Service("summary_backup")));
        var open = Ui.Push(template ? "Свернуть" : "Изменить", () => { template = !template; Draw(); });
        Add(Setting.Of(Glyph.Edit, "Что писать в каждом разделе", "Заголовки закреплены: по ним итоги читают другие программы", open, template ? Template() : null).With(t => t.Margin = new Thickness(0, 8, 0, 0)));
    }

    private ServiceTile Service(string key)
    {
        var now = turn;
        return new ServiceTile(shell, key, checks, to =>
        {
            checks.Remove(key);
            Set(key, to.Length == 0 ? null : new JsonObject { ["via"] = to }, draw: true);
        }, () => now == turn && !left);
    }

    private StackPanel Template()
    {
        var text = Hub.Settings.Str("summary_template") ?? Api.Call("template").Str("text")!;
        var form = Ui.Column(4);
        var boxes = new List<(string Title, TextBox Box)>();
        foreach (var part in ("\n" + text.Replace("\r", "")).Split("\n## ", StringSplitOptions.RemoveEmptyEntries).Where(p => p.Trim().Length > 0))
        {
            var (title, words) = part.IndexOf('\n') is >= 0 and var cut ? (part[..cut].Trim(), part[(cut + 1)..].Trim()) : (part.Trim(), "");
            var box = new TextBox { Text = words.Replace('\n', '\r'), AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, MinHeight = 56 }.Named(title);
            boxes.Add((title, box));
            form.Children.Add(Ui.Row(8, Ui.Text(title, bold: true), Ui.Icon(Glyph.Key, 12, "text3")).With(r => r.Margin = new Thickness(0, 10, 0, 0)));
            form.Children.Add(box);
        }

        form.Children.Add(Ui.Row(8, Ui.Push("Сохранить", () =>
        {
            template = false;
            Set("summary_template", string.Join("\n\n", boxes.Select(b => $"## {b.Title}\n{b.Box.Text.Replace('\r', '\n').Trim()}")), true, "Шаблон сохранён, следующие итоги будут по нему");
        }, look: "accent"), Ui.Push("Вернуть исходный", () =>
        {
            template = false;
            Set("summary_template", null, true, "Шаблон возвращён к исходному");
        })).With(r => r.Margin = new Thickness(0, 12, 0, 0)));
        return form;
    }

    // ---------- календари ----------

    /// <summary>Спрашивает WinCal о календарях. Без ответа — причина словами.</summary>
    public static async Task<(List<JsonNode>? List, string? Error, double Updated)> WinCal()
    {
        try
        {
            var answer = await Api.Ask("check", ("what", "calendar"));
            return ([.. answer.List("calendars")], null, answer.Num("updated"));
        }
        catch (RecoException e)
        {
            return (null, e.Message, 0);
        }
    }

    public static UIElement CalendarRow(JsonNode c, Shell shell, bool card)
    {
        var (id, name) = (c.Str("id")!, c.Str("name") ?? "Без названия");
        var n = (int)c.Num("week");
        var about = (c.Str("group") is { } group ? group + ", " : "") + (n == 0 ? "на этой неделе событий нет" : $"{Say.Count(n, "событие", "события", "событий")} на этой неделе");
        bool On() => Hub.Settings?["calendars"] is not JsonArray only || only.Any(o => o?.ToString() == id);
        return new Setting(Ui.Icon(Glyph.Calendar, 18), name, about, Ui.Switch(name, On(), on => shell.Try(async () =>
        {
            var all = (await WinCal()).List?.Select(x => x.Str("id")!).ToList() ?? [];
            var chosen = Hub.Settings?["calendars"] is JsonArray only ? only.Select(o => o!.ToString()).ToList() : all;
            chosen = on ? [.. chosen.Append(id).Distinct()] : [.. chosen.Where(x => x != id)];
            // отмечены все — новые календари тоже подойдут
            await Hub.Set(("calendars", all.Count > 0 && all.All(chosen.Contains) ? null : Array(chosen)));
        })), card: card) { Folds = false };
    }

    private void Calendars()
    {
        Add(Note("Отсюда берутся тема и участники. На запуск записи календарь не влияет."));
        var said = new Border();
        var list = Ui.Column(4);
        void Fill()
        {
            var now = turn;
            said.Child = Ui.Bar("wait", null, "Проверяю…");
            shell.Try(async () =>
            {
                var (all, error, updated) = await WinCal();
                if (now != turn)
                {
                    return;
                }

                list.Children.Clear();
                if (all is null)
                {
                    said.Child = Ui.Bar("warn", "WinCal не отвечает", $"{Say.Cap(error!)}. Запись работает, темы подставятся, когда он появится.");
                    return;
                }

                said.Child = Ui.Bar("ok", null, $"WinCal отвечает, {Say.Count(all.Count, "календарь", "календаря", "календарей")}." + (updated > 0 ? $" Последнее обновление в {Say.At(updated / 1000)}." : ""));
                list.Children.Add(Ui.Head("Где искать встречу"));
                list.Children.Add(Group(all.OrderByDescending(c => c.Num("week")).Select(c => CalendarRow(c, shell, card: false))));
            });
        }

        var row = Ui.Row(8, Ui.Push("Проверить", Fill), Ui.Switch("Брать тему и участников из WinCal", Hub.Settings.Is("calendar"), on => Set("calendar", on, draw: true)));
        var card = Setting.Of(Glyph.Calendar, "WinCal", "Только чтение, пароли от почты вводить не нужно", row, Hub.Settings.Is("calendar") ? said : null);
        card.Words.Children[0] = Ui.Link("WinCal", "https://github.com/poznik/wincal-pub");
        Add(card);
        if (Hub.Settings.Is("calendar"))
        {
            Add(list);
            Fill();
        }
    }

    // ---------- хранение ----------

    private void Keep()
    {
        var folder = Hub.Settings.Str("meetings") ?? "";
        Add(Setting.Of(Glyph.Folder, "Папка встреч", folder, Ui.Row(8, Ui.Push("Открыть", () => shell.Try(() => Api.Run("show", ("path", folder)))), Ui.Push("Изменить…", () => shell.Try(Move)))));
        Add(Ui.Head("Звук после расшифровки"));
        var days = Hub.Settings?["keep_audio_days"] is JsonValue v ? (int)Json.Of(v) : (int?)null;
        var size = new Dictionary<string, TextBlock>();
        RadioButton Option(string id, string name, string about, int? value, FrameworkElement? more = null)
        {
            size[id] = Ui.Text(about, 12, "text2");
            var row = Ui.Columns(12, "* auto", Ui.Column(2, Ui.Text(name), size[id]), more);
            var on = value == days || (id == "days" && days is > 0);
            var button = new RadioButton { Content = row, IsChecked = on, GroupName = "audio", HorizontalContentAlignment = HorizontalAlignment.Stretch, HorizontalAlignment = HorizontalAlignment.Stretch, Padding = new Thickness(12, 4, 0, 4), Margin = new Thickness(16, 10, 16, 10) }.Named(name);
            button.Checked += (_, _) => Hub.Safely("хранение", () => Set("keep_audio_days", value));
            return button;
        }

        var number = Number("keep_audio_days", "дней", 3650, n => Set("keep_audio_days", Math.Max(1, n), draw: true), days is > 0 ? days : 14);
        Add(Group([
            Option("now", "Удалять сразу", "Расшифровать другой моделью уже не получится", 0),
            Option("days", "Хранить", "", days is > 0 ? days : 14, number),
            Option("all", "Хранить всегда", "", null),
        ]));
        Add(Note("Звук встречи, которую не удалось расшифровать, сам не удаляется. Удалённые вручную встречи попадают в корзину Windows.").With(t => t.Margin = new Thickness(0, 8, 0, 0)));
        Add(Ui.Head("Занято на диске"));
        var disk = new Border();
        Add(Ui.Box(disk, 16));
        Add(Ui.Head("Записи Amanu"));
        var import = new Border();
        Add(import);
        Import(import);
        var now = turn;
        shell.Try(async () =>
        {
            var d = await Api.Run("disk");
            if (now != turn)
            {
                return;
            }

            var (audio, models, texts) = (d.Num("audio"), d.Num("models"), d.Num("texts"));
            // дорожек две, у каждой свой битрейт
            var perDay = d.Num("seconds_per_day") * (Hub.Settings.Str("quality") == "high" ? 16_000 : 8_000);
            size["days"].Text = $"При нынешней нагрузке займёт около {Say.Size(perDay * (days is > 0 ? days.Value : 14))}";
            size["all"].Text = $"Около {Say.Size(perDay * 30)} в месяц";
            var all = Math.Max(1, audio + models + texts);
            var line = new Grid { Height = 8, CornerRadius = new CornerRadius(4), ColumnSpacing = 2, Margin = new Thickness(0, 8, 0, 6) };
            var legend = new Flow { Gap = 16 };
            foreach (var (part, name, color) in new[] { (audio, "Звук", "me"), (models, "Модели", "s2"), (texts, "Тексты", "s3") })
            {
                line.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(Math.Max(.004, part / all), GridUnitType.Star) });
                var box = new Border { Background = Paint.Of(color) };
                Grid.SetColumn(box, line.ColumnDefinitions.Count - 1);
                line.Children.Add(box);
                legend.Children.Add(Ui.Row(6, new Border { Width = 9, Height = 9, Background = Paint.Of(color) }, Ui.Text($"{name} {Say.Size(part)}", 12, "text2", wrap: false)));
            }

            disk.Child = Ui.Columns(16, "20 *", Ui.Icon(Glyph.Disk, 18), Ui.Column(0, Ui.Text($"{Say.Size(all)}, свободно {Say.Size(d.Num("free_mb") * 1e6)}"), line, legend));
        });
    }

    private async Task Move()
    {
        var picker = new FolderPicker { SuggestedStartLocation = PickerLocationId.ComputerFolder };
        picker.FileTypeFilter.Add("*");
        WinRT.Interop.InitializeWithWindow.Initialize(picker, shell.Handle);
        if (await picker.PickSingleFolderAsync() is not { } to)
        {
            return;
        }

        var n = (await Api.Run("list")).Items().Count();
        var move = false;
        if (n > 0)
        {
            var with = new RadioButton { Content = $"Перенести {Say.Count(n, "встречу", "встречи", "встреч")}", IsChecked = true, GroupName = "move" };
            var stay = new RadioButton { Content = "Оставить на прежнем месте, в списке их не будет", GroupName = "move" };
            if (!await shell.Dialog("Новая папка встреч", Ui.Column(8, Ui.Text(to.Path, color: "text2"), with, stay), "Сменить папку"))
            {
                return;
            }

            move = with.IsChecked == true;
        }

        var done = await Api.Ask("folder", ("to", to.Path), ("move", move));
        await Hub.Reread();
        Draw();
        var (moved, copied, left) = (done.Num("moved"), done.Num("copied"), done.Num("left"));
        shell.Toast(left > 0 ? $"Папка сменилась, {Say.Count((int)left, "встреча осталась", "встречи остались", "встреч осталось")} на прежнем месте"
            : copied > 0 ? "Папка сменилась, встречи скопированы, прежние остались на месте" : "Папка сменилась");
    }

    public static string Amanu => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Amanu Recordings");

    private void Import(Border place)
    {
        var button = Ui.Push("Перенести", () => { });
        var said = new Border { Visibility = Visibility.Collapsed };
        var row = Setting.Of(Glyph.Import, "Перенести встречи из Amanu", "Копирует расшифровки, итоги и имена. Записи Amanu остаются на месте", button, said);
        place.Child = row;
        button.IsEnabled = false;
        shell.Try(async () =>
        {
            var n = (int)(await Api.Ask("import", ("from", Amanu), ("count", true))).Num("found");
            row.Words.Children.Add(Ui.Text(n == 0 ? $"В папке {Amanu} записей нет" : $"Найдено: {Say.Count(n, "запись", "записи", "записей")}", 12, "text3"));
            button.IsEnabled = n > 0;
        });
        button.Click += (_, _) => shell.Try(async () =>
        {
            button.IsEnabled = false;
            var bar = new ProgressBar { Maximum = 1 };
            said.Fill(bar);
            void Show()
            {
                if (Hub.Work?["import"] is JsonArray { Count: 2 } at && Json.Of(at[1]) > 0)
                {
                    bar.Value = Json.Of(at[0]) / Json.Of(at[1]);
                }
            }

            live.Add(Show);
            watch.Start();
            try
            {
                var done = await Api.Ask("import", ("from", Amanu));
                var (copied, skipped) = ((int)done.Num("copied"), (int)done.Num("skipped"));
                said.Fill(Ui.Bar("ok", null, copied == 0 ? "Всё уже перенесено." : $"Перенесено: {Say.Count(copied, "встреча", "встречи", "встреч")}." + (skipped > 0 ? $" Пропущено: {skipped}, они уже есть или пусты." : "")));
            }
            catch (RecoException)
            {
                said.Fill(null);
                throw;
            }
            finally
            {
                live.Remove(Show);
                button.IsEnabled = true;
            }
        });
    }

    // ---------- хуки ----------

    private static readonly (string Id, string Name)[] Events =
    [
        ("summary.ready", "Готовы итоги"), ("transcript.ready", "Готова расшифровка"), ("meeting.updated", "Исправлены тема, имена или итоги"),
        ("meeting.failed", "Этап не удался"), ("recording.started", "Запись началась"), ("recording.stopped", "Запись закрыта"),
    ];

    private static string EventName(string? id) => Events.FirstOrDefault(e => e.Id == id).Name ?? id ?? "";

    private void Hooks()
    {
        Add(Note("Хук запускает твою команду, когда закончился этап. Описание события приходит ей в JSON на стандартный ввод, {session} заменяется на папку встречи."));
        var hooks = Hub.Settings.List("hooks").Select(h => (Event: h.Str("event")!, Run: h.Str("run")!)).ToList();
        JsonArray Pack(IEnumerable<(string Event, string Run)> all) => [.. all.Select(h => (JsonNode)new JsonObject { ["event"] = h.Event, ["run"] = h.Run })];
        foreach (var (hook, i) in hooks.Select((h, i) => (h, i)))
        {
            var acts = Ui.Row(4, Ui.Push("Проверить…", () => shell.Try(() => TryHook(hook.Event, hook.Run))), Ui.Tool(Glyph.Edit, "Изменить", () => shell.Try(async () =>
            {
                if (await HookForm("Изменить хук", "Сохранить", hook) is { } next)
                {
                    hooks[i] = next;
                    await Hub.Set(("hooks", Pack(hooks)));
                    Draw();
                }
            })), Ui.Tool(Glyph.Trash, "Удалить хук", () => shell.Try(async () =>
            {
                await Hub.Set(("hooks", Pack(hooks.Where((_, n) => n != i))));
                Draw();
                shell.Toast("Хук удалён", "Вернуть", () => Set("hooks", Pack(hooks), draw: true));
            })));
            var row = Setting.Of(Glyph.Code, EventName(hook.Event), hook.Event, acts);
            row.Words.Children.Add(Ui.Text(hook.Run, 12, "text2").With(t => t.FontFamily = Ui.Mono));
            Add(row);
        }

        Add(Ui.Push("Добавить хук…", () => shell.Try(async () =>
        {
            if (await HookForm("Новый хук", "Добавить", null) is { } next)
            {
                await Hub.Set(("hooks", Pack(hooks.Append(next))));
                Draw();
            }
        }), Glyph.Add).With(b => b.Margin = new Thickness(0, 4, 0, 0)));
        if (hooks.Count > 0)
        {
            Add(Ui.Head("Для всех хуков"));
            Add(Setting.Of(Glyph.History, "Остановить, если работает дольше", null, Number("hook_seconds", "секунд", 3600, n => Set("hook_seconds", Math.Max(1, n)))));
            var log = Path.Combine(Hub.Home, "logs", "hooks.txt");
            Add(Setting.Of(Glyph.Text, "Последние запуски", "Всё, что команды вывели на экран", Ui.Push("Открыть", () => shell.Try(async () =>
            {
                if (File.Exists(log))
                {
                    await Api.Run("show", ("path", log));
                }
                else
                {
                    shell.Toast("Хуки ещё не запускались");
                }
            }))));
        }
    }

    private async Task<(string Event, string Run)?> HookForm(string title, string yes, (string Event, string Run)? was)
    {
        var chosen = was?.Event ?? Events[0].Id;
        var when = Ui.Pick("Когда запускать", Events.Select(e => (e.Id, e.Name)), chosen, id => chosen = id);
        when.Header = "Когда запускать";
        when.HorizontalAlignment = HorizontalAlignment.Stretch;
        var run = new TextBox { Header = "Команда", PlaceholderText = "программа {session}", Text = was?.Run ?? "", FontFamily = Ui.Mono, TextWrapping = TextWrapping.Wrap };
        var body = Ui.Column(12, when, run);
        body.Width = 420;
        return await shell.Dialog(title, body, yes) && run.Text.Trim().Length > 0 ? (chosen, run.Text.Trim()) : null;
    }

    private async Task TryHook(string name, string run)
    {
        var all = (await Api.Run("list", ("first", 30))).Items().Select(Card.Read).Where(c => !c.Recording).Take(8).ToList();
        if (all.Count == 0)
        {
            shell.Toast("Проверять не на чем: встреч ещё нет");
            return;
        }

        var id = all[0].Id;
        var on = Ui.Pick("На какой встрече", all.Select(c => (c.Id, $"{Say.DayMonth(c.Start)}, {c.Start:HH:mm}: {(c.Topic.Length > 44 ? c.Topic[..44] + "…" : c.Topic)}")), id, v => id = v);
        on.Header = "На какой встрече";
        on.HorizontalAlignment = HorizontalAlignment.Stretch;
        var body = Ui.Column(12, on, Ui.Text("Команда получит настоящую папку этой встречи.", color: "text2"));
        body.Width = 420;
        if (!await shell.Dialog("Проверить хук", body, "Запустить"))
        {
            return;
        }

        var done = await Api.Ask("hook", ("event", name), ("run", run), ("id", id));
        var output = (done.Str("output") ?? "").Trim();
        var text = Ui.Text((output.Length > 0 ? output : "Команда ничего не вывела.") + $"\n\nКод завершения {done.Num("code"):0}, {done.Num("ms") / 1000:0.0} с", 12).With(t => { t.FontFamily = Ui.Mono; t.IsTextSelectionEnabled = true; });
        await shell.Dialog(done.Num("code") == 0 ? "Хук сработал" : "Хук ответил ошибкой", new ScrollViewer { Content = text, MaxHeight = 360, Width = 440 }, "Понятно", "Закрыть");
    }
}
