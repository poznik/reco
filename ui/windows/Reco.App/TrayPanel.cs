using System.Text.Json.Nodes;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;
using VirtualKey = Windows.System.VirtualKey;

namespace Reco.App;

/// <summary>Панель у значка. Макет prototype/ui/tray.html.</summary>
public sealed partial class TrayPanel : Window
{
    private const double Wide = 372;

    private readonly StackPanel body = new() { VerticalAlignment = VerticalAlignment.Top };
    private readonly ScrollViewer scroll;
    private readonly Grid root = new();
    private readonly List<Action> live = [];
    private PointInt32? point;
    private string shape = "";
    private uint? dropping;
    private long hidden;
    private List<Card> recent = [];
    private Feed? feed;

    public bool Open { get; private set; }

    public TrayPanel()
    {
        Title = "Reco: панель";
        SystemBackdrop = new DesktopAcrylicBackdrop();
        var kind = OverlappedPresenter.Create();
        (kind.IsResizable, kind.IsMaximizable, kind.IsMinimizable, kind.IsAlwaysOnTop) = (false, false, false, true);
        kind.SetBorderAndTitleBar(true, false);
        AppWindow.SetPresenter(kind);
        AppWindow.IsShownInSwitchers = false;
        scroll = new ScrollViewer { Content = body, HorizontalScrollMode = ScrollMode.Disabled };
        root.Children.Add(scroll);
        Content = root;
        body.SizeChanged += (_, _) => Hub.Safely("панель", Place);
        root.PreviewKeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Escape)
            {
                e.Handled = true;
                Hide();
            }
        };
        root.ActualThemeChanged += (_, _) => Hub.Safely("тема", () =>
        {
            Paint.Follow(root.ActualTheme);
            feed = null;
            Draw(always: true);
        });
        Activated += (_, e) =>
        {
            if (e.WindowActivationState == WindowActivationState.Deactivated && !Rehearsal.On)
            {
                Hub.Safely("панель", Hide);
            }
        };
        Closed += (_, _) =>
        {
            if (Open)
            {
                Open = false;
                Hub.Lively(false);
            }

            Hub.Ticked -= Tick;
            Hub.Moved -= Reload;
            Hub.Learned -= Tick;
        };
        Hub.Ticked += Tick;
        Hub.Moved += Reload;
        Hub.Learned += Tick;
    }

    /// <summary>Щелчок по значку: открыть или закрыть.</summary>
    public void Toggle(PointInt32? at)
    {
        // нажатие на значок уже спрятало панель, отпускание не должно открыть её снова
        if (!Open && Environment.TickCount64 - hidden < 700)
        {
            hidden = 0;
            return;
        }

        if (Open)
        {
            Hide();
            return;
        }

        (point, Open, dropping, feed) = (at, true, null, null);
        Hub.Lively(true);
        Draw(always: true);
        Reload();
        _ = Hub.Refresh();
        Place();
        AppWindow.Show(!Rehearsal.On);
        if (Rehearsal.On)
        {
            return;
        }

        Activate();
        Native.SetForegroundWindow(WinRT.Interop.WindowNative.GetWindowHandle(this));
    }

    public void Hide()
    {
        if (!Open)
        {
            return;
        }

        (Open, hidden) = (false, Environment.TickCount64);
        Hub.Lively(false);
        AppWindow.Hide();
        App.One.PanelHidden();
    }

    private void Place()
    {
        if (!Open)
        {
            return;
        }

        var at = point ?? new PointInt32(int.MaxValue / 2, int.MaxValue / 2);
        var area = (point is null ? DisplayArea.Primary : DisplayArea.GetFromPoint(at, DisplayAreaFallback.Nearest)).WorkArea;
        // окно сначала переезжает на нужный экран: масштаб у экранов бывает разный
        if (root.XamlRoot is null)
        {
            AppWindow.Move(new PointInt32(area.X + area.Width / 2, area.Y + area.Height / 2));
        }

        var scale = Native.GetDpiForWindow(WinRT.Interop.WindowNative.GetWindowHandle(this)) / 96.0;
        body.Measure(new Windows.Foundation.Size(Wide, double.PositiveInfinity));
        var (gap, w) = ((int)(12 * scale), (int)(Wide * scale));
        var h = (int)Math.Min(Math.Ceiling(body.DesiredSize.Height * scale), area.Height - 2 * gap);
        Native.Fit(this, w, h);
        var size = AppWindow.Size;
        var x = Math.Clamp(at.X - size.Width / 2, area.X + gap, area.X + area.Width - size.Width - gap);
        // панель задач бывает и сверху
        var y = point is not null && at.Y < area.Y + area.Height / 2 ? area.Y + gap : area.Y + area.Height - size.Height - gap;
        AppWindow.Move(Rehearsal.On ? new PointInt32(-20_000, 0) : new PointInt32(x, y));
    }

    // ---------- содержимое ----------

    private async void Reload()
    {
        if (!Open)
        {
            return;
        }

        try
        {
            recent = [.. (await Api.Run("list", ("first", 12))).Items().Select(Card.Read)];
            Draw(always: true);
        }
        catch (Exception e)
        {
            Hub.Fault("панель", e);
        }
    }

    private void Tick()
    {
        if (Open)
        {
            Draw(always: false);
            foreach (var act in live)
            {
                act();
            }
        }
    }

    /// <summary>От чего зависит вид. Таймер, уровни и проценты меняются на месте.</summary>
    private string Shape()
    {
        var calls = string.Join(';', Hub.State.List("calls").Select(c => $"{c.Num("id")} {c.Is("paused")} {Closing.On(c) || c.Num("silent") >= 20} {Closing.On(c)} {c.Is("blind")} {c.Is("mic_down")} {c.Str("folder")}"));
        var work = Hub.Work;
        return $"{Hub.Alive}|{calls}|{Hub.Work?["fetch"].Is("waiting")}|{Hub.State.Str("problem")}|{Hub.State?["quiet_until"]}|{Hub.State.Num("apps")}|{Hub.Now.Str("folder")} {Hub.Now.Str("what")}|{work?["stuck"]?.ToJsonString()}|{work.Num("lacking_mb") > 0} {work.Num("texts") > 0}|{work?["fetch"].List("ids").Count()}|{dropping}|{Hub.Settings.Is("live")} {Hub.Settings.Is("bubbles")} {Hub.State?["live_lacks"].Num("mb") > 0}|{Updates.Shape}|{string.Join(',', recent.Select(r => (int)r.Look))}";
    }

    private void Draw(bool always)
    {
        var now = Shape();
        if (!always && now == shape)
        {
            return;
        }

        shape = now;
        live.Clear();
        body.Children.Clear();
        var skip = new HashSet<string>();
        var calls = Hub.State.List("calls").ToList();
        if (!Hub.Alive)
        {
            Part(State_(Ui.Icon(Glyph.Warn, 20, "caution"), "Reco не запущен"), Ui.Text("Созвоны не записываются.", color: "text2"),
                Full("Запустить", () => Do(async () => { await Api.Run("start"); await Task.Delay(700); await Hub.Refresh(); }), "accent"));
        }
        else if (calls.Count > 0)
        {
            foreach (var (call, n) in calls.Select((c, n) => (c, n)))
            {
                Call(call, n > 0, calls.Count);
            }

            Speech(calls);
        }
        else if (Hub.State?["quiet_until"] is JsonValue until)
        {
            Part(State_(Ui.Icon(Glyph.Quiet, 20), $"Не записываю до {Say.At(Json.Of(until))}"), Ui.Text("Созвоны до этого времени в записи не попадут.", color: "text2"),
                Full("Включить запись сейчас", () => Order("quiet", ("until", null)), "accent"));
        }
        else if (Hub.State.Str("problem") is { } problem)
        {
            Part(State_(Ui.Icon(Glyph.Warn, 20, "caution"), "Запись не работает"), Ui.Text(Say.Cap(problem) + ".", color: "text2"));
        }
        else if (Hub.Now is { } work)
        {
            skip.Add(work.Str("folder") ?? "");
            Working(work);
        }
        else if (Hub.Work?["stuck"] is JsonArray { Count: 2 } stuck)
        {
            skip.Add(stuck[0]!.ToString());
            Stuck(stuck[0]!.ToString(), stuck[1]!.ToString());
        }
        else if (Hub.Work.Num("texts") > 0 && Hub.Work.Num("lacking_mb") > 0)
        {
            Models();
        }
        else
        {
            Idle();
        }

        var reading = calls.Count > 0 && Hub.Settings.Is("live");
        var rest = recent.Where(c => !c.Recording && !skip.Contains(c.Id)).Take(calls.Count > 1 || reading ? 0 : 3).ToList();
        if (rest.Count > 0)
        {
            body.Children.Add(Recent(rest));
        }

        if (Updates.Any && Updates.Button(() => Do(Updates.Install), live.Add) is { } update)
        {
            update.VerticalAlignment = VerticalAlignment.Center;
            body.Children.Add(Foot(Ui.Text($"Есть версия {Updates.Version}", wrap: false).With(t => (t.Margin, t.VerticalAlignment) = (new Thickness(8, 6, 8, 6), VerticalAlignment.Center)), update));
        }

        var all = Ui.Plain(Ui.Text("Все записи", wrap: false), () => App.One.ShowMain().ShowRecords()).With(b => b.Padding = new Thickness(12, 6, 12, 7));
        body.Children.Add(Foot(all, Ui.Tool(Glyph.Settings, "Настройки", () => App.One.ShowMain().ShowSettings())));
        foreach (var act in live)
        {
            act();
        }

        Place();
    }

    private static Border Foot(UIElement left, UIElement right) => new()
    {
        Child = Ui.Columns(8, "auto * auto", left, null, right), Padding = new Thickness(8, 6, 8, 6),
        BorderBrush = Paint.Of("divider"), BorderThickness = new Thickness(0, 1, 0, 0), Background = Paint.Of("hover"),
    };

    private void Part(params UIElement?[] items)
    {
        var part = Ui.Column(12, items);
        part.Padding = new Thickness(16, 16, 16, 14);
        part.BorderBrush = Paint.Of("divider");
        part.BorderThickness = new Thickness(0, body.Children.Count > 0 ? 1 : 0, 0, 0);
        body.Children.Add(part);
    }

    private static StackPanel State_(FrameworkElement sign, string text) => Ui.Row(10, sign, Ui.Text(text, bold: true, wrap: false));

    private static Button Full(string text, Action act, string look = "", string? glyph = null) =>
        Ui.Push(text, act, glyph, look).With(b => b.HorizontalAlignment = HorizontalAlignment.Stretch);

    private static Grid Pair(FrameworkElement a, FrameworkElement b) => Ui.Columns(8, "* *", a, b);

    private void Idle()
    {
        var apps = Hub.Settings.List("apps").Select(a => $"«{Hub.AppName(a.ToString())}»").ToList();
        var text = apps.Count == 0 ? "Программы для созвонов не выбраны, сам я ничего не запишу."
            : $"Запишу сам, когда начнётся разговор в {(apps.Count == 1 ? "программе" : "программах")} {(apps.Count == 1 ? apps[0] : string.Join(", ", apps[..^1]) + " или " + apps[^1])}.";
        var quiet = Full("Не записывать до…", () => { });
        quiet.Flyout = Quiet();
        Part(State_(Ui.Sign("idle", 20), "Жду созвон"), Ui.Text(text, color: "text2"),
            apps.Count == 0 ? Full("Выбрать программы", () => App.One.ShowMain().ShowSettings("apps"), "accent") : null,
            Pair(Full("Записать сейчас", () => Order("record")), quiet));
    }

    private MenuFlyout Quiet()
    {
        var menu = new MenuFlyout { Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.Bottom, ShouldConstrainToRootBounds = false };
        void Add(string text, DateTime until) => menu.Items.Add(Ui.Item(text, null, () => Order("quiet", ("until", new DateTimeOffset(until).ToUnixTimeSeconds()))));
        var now = DateTime.Now;
        Add($"{now.AddMinutes(30):HH:mm}, на 30 минут", now.AddMinutes(30));
        Add($"{now.AddHours(1):HH:mm}, на час", now.AddHours(1));
        Add($"{now.AddHours(2):HH:mm}, на 2 часа", now.AddHours(2));
        Add("До конца дня", DateTime.Today.AddDays(1));
        return menu;
    }

    private void Call(JsonNode call, bool second, int count)
    {
        var id = (uint)call.Num("id");
        var folder = call.Str("folder");
        JsonNode? Fresh() => Hub.State.List("calls").FirstOrDefault(c => (uint)c.Num("id") == id);
        var card = recent.Find(c => c.Id == folder);
        var paused = call.Is("paused");
        var closing = Closing.On(call);
        var time = Ui.Text("", count > 1 ? 20 : 40, bold: true, wrap: false);
        live.Add(() => time.Text = Say.Clock(Fresh().Num("seconds")));
        var app = call.Str("app");
        var who = Hub.AppName(app) + (card is { People.Count: > 0 } ? ", " + Say.People(card.People) : "");
        var head = Ui.Row(10, closing ? Status.Over() : paused ? Ui.Icon(Glyph.Pause, 14, "text2") : Status.Dot(), time, paused ? Ui.Text("на паузе", color: "text2") : null);
        var topic = Ui.Column(4, Ui.Text(card?.Topic ?? "Без темы", bold: true, lines: 2), Ui.Columns(6, "auto *", Ui.AppIcon(app), Ui.Text(who, color: "text2", wrap: false)));
        var silent = call.Num("silent") >= 20 && !paused;
        var meters = Ui.Column(10,
            call.Is("mic_down") ? Quiet_(Glyph.Mic, "Микрофон", "не отдаёт звук") : Meter(Glyph.Mic, "Микрофон", "me", () => Fresh().List("levels").Select(l => Json.Of(l)).FirstOrDefault()),
            silent ? Quiet_(Glyph.NoSound, "Звонок", "", t => live.Add(() => t.Text = $"тишина {Say.Clock(Fresh().Num("silent"))}")) : Meter(Glyph.Volume, "Звонок", "s2", () => Fresh().List("levels").Select(l => Json.Of(l)).Skip(1).FirstOrDefault()));
        var warn = call.Is("mic_down") ? Ui.Bar("warn", null, "Твоего голоса нет в записи: микрофон занят или отключён.")
            : call.Is("blind") ? Ui.Bar("warn", null, $"«{Hub.AppName(app)}» не отдаёт звук. Пишу всё, что слышно в наушниках: музыка и уведомления тоже попадут в запись.") : null;
        if (dropping == id)
        {
            Part(head, topic, Ui.Text("Удалить запись без возможности вернуть?"), Pair(Full("Удалить", () => { dropping = null; Order("discard", ("id", id)); }, "stop"), Full("Писать дальше", () => { dropping = null; Draw(always: true); })));
            return;
        }

        var stop = Full("Стоп", () => Order("stop", ("id", id)), "stop", Glyph.Stop);
        var pause = Full(paused ? "Продолжить" : "Пауза", () => Order("pause", ("id", id), ("on", !paused)), glyph: paused ? Glyph.Play : Glyph.Pause);
        var drop = Ui.Plain(Ui.Text(count > 1 ? "Не сохранять" : "Не сохранять эту встречу", wrap: false), () => { dropping = id; Draw(always: true); });
        (drop.HorizontalAlignment, drop.Padding) = (HorizontalAlignment.Stretch, new Thickness(12, 6, 12, 7));
        if (closing)
        {
            var countdown = new Closing();
            live.Add(() => countdown.Tick(Fresh()));
            meters = countdown.View;
        }

        Part(head, topic, meters, warn, Ui.Column(8, Pair(stop, pause), drop));
    }

    /// <summary>Живой текст: выключатели и лента созвона, который сейчас говорит.</summary>
    private void Speech(List<JsonNode> calls)
    {
        var on = Hub.Settings.Is("live");
        Grid Switch(string key, string name, string? about, UIElement? more = null)
        {
            var words = Ui.Column(0, Ui.Text(name, wrap: false), about is null ? null : Ui.Text(about, 12, "text2"));
            words.VerticalAlignment = VerticalAlignment.Center;
            var row = Ui.Columns(8, "* auto auto", words, more, Ui.Switch(name, Hub.Settings.Is(key), v => Do(() => Hub.Set((key, v)))));
            row.MinHeight = 36;
            return row;
        }

        var gear = Ui.Tool(Glyph.Settings, "Настроить облачка", () => App.One.ShowMain().ShowSettings("live"), 28, 14).With(b => b.VerticalAlignment = VerticalAlignment.Center);
        var lacks = on ? SettingsPage.LiveModel(() => Draw(always: true)) : null;
        var part = Ui.Column(0, Switch("live", "Живой текст", on ? null : "Около 290 МБ памяти, пока идёт созвон"),
            on && lacks is null ? Switch("bubbles", "Облачка над виджетом", null, gear) : null, lacks);
        (part.Padding, part.BorderBrush, part.BorderThickness) = (new Thickness(16, 6, 16, lacks is null ? 6 : 14), Paint.Of("divider"), new Thickness(0, 1, 0, 0));
        body.Children.Add(part);
        if (!on || lacks is not null)
        {
            feed = null;
            return;
        }

        var call = calls.Find(c => !c.Is("paused") && !Closing.On(c)) ?? calls[0];
        var (id, folder) = ((uint)call.Num("id"), call.Str("folder"));
        if (feed is null || feed.Call != id || feed.Folder != folder)
        {
            feed = new Feed(id, folder);
        }

        body.Children.Add(feed.View);
        live.Add(feed.Ask);
    }

    private static Grid Quiet_(string glyph, string name, string text, Action<TextBlock>? live = null)
    {
        var said = Ui.Text(text, color: "caution", wrap: false);
        live?.Invoke(said);
        return Ui.Columns(8, "14 76 *", Ui.Icon(glyph, 14, "caution"), Ui.Text(name, wrap: false), said);
    }

    private Grid Meter(string glyph, string name, string color, Func<double> level)
    {
        var fill = new Border { CornerRadius = new CornerRadius(2), Background = Paint.Of(color), HorizontalAlignment = HorizontalAlignment.Left, Width = 0 };
        var bar = new Border { Height = 4, CornerRadius = new CornerRadius(2), Background = Paint.Of("track"), Child = fill, VerticalAlignment = VerticalAlignment.Center };
        var shown = 0.0;
        live.Add(() =>
        {
            // вверх сразу, вниз плавно: так глаз успевает увидеть речь
            shown = Math.Max(Track.Loud(level()), shown - .12);
            fill.Width = Math.Max(0, bar.ActualWidth * Math.Clamp(shown, 0, 1));
        });
        return Ui.Columns(8, "14 76 *", Ui.Icon(glyph, 14, "text2"), Ui.Text(name, wrap: false), bar);
    }

    private void Working(JsonNode work)
    {
        var card = recent.Find(c => c.Id == work.Str("folder"));
        var summary = work.Str("what") == "summary";
        var percent = Ui.Text("", color: "text2", wrap: false);
        var bar = new ProgressBar { Maximum = 100, IsIndeterminate = summary };
        live.Add(() =>
        {
            percent.Text = summary ? $"{Hub.Now.Num("seconds"):0} с" : $"{Hub.Now.Num("part") * 100:0} %";
            bar.Value = Hub.Now.Num("part") * 100;
        });
        Part(State_(Ui.Ring(18), summary ? "Готовлю итоги" : work.Str("what") == "voices" ? "Узнаю голоса" : "Расшифровываю"),
            Ui.Column(6, Ui.Text(card?.Topic ?? "Без темы", bold: true, lines: 2), Ui.Columns(8, "* auto", Ui.Text(card is null ? "" : $"{Say.Day(card.Start)}, {card.Start:HH:mm}, {Say.Length(card.Minutes)}", color: "text2", wrap: false), percent), bar),
            Ui.Text("Новый созвон запишется как обычно, обработка подождёт.", color: "text2"));
    }

    private void Stuck(string folder, string text)
    {
        var card = recent.Find(c => c.Id == folder);
        var stage = card?.Trouble.Str("stage") ?? "summary";
        Part(State_(Ui.Icon(Glyph.Warn, 20, "caution"), stage == "summary" ? "Итоги не готовы" : "Встреча не расшифрована"),
            Ui.Column(4, card is null ? null : Ui.Text(card.Topic, bold: true, lines: 2), Ui.Text(Say.Cap(text) + ".", color: "text2")),
            Pair(Full("Открыть", () => App.One.Open(folder)), Full("Повторить", () => Order("retry", ("ids", new JsonArray(folder)), ("stage", stage)), "accent")));
    }

    private void Models()
    {
        var on = Hub.Work?["fetch"].List("ids").Any() == true;
        var bar = new ProgressBar { Maximum = 100, Visibility = on ? Visibility.Visible : Visibility.Collapsed };
        live.Add(() => bar.Value = Hub.Work?["fetch"].Num("part") * 100 ?? 0);
        Part(State_(Ui.Icon(Glyph.Download, 20), !on ? "Расшифровать пока нечем" : Hub.Work?["fetch"].Is("waiting") == true ? "Скачивание прервалось, пробую снова" : "Скачиваю модели"),
            Ui.Text(on ? "Записанные встречи расшифруются сами, когда модели скачаются." : $"Встречи записаны. Для расшифровки нужны модели, {Hub.Work.Num("lacking_mb"):0} МБ.", color: "text2"), bar,
            on ? Full("Остановить", () => Order("cancel")) : Full("Скачать", () => Order("fetch"), "accent", Glyph.Download));
    }

    private static Border Recent(List<Card> cards)
    {
        var list = Ui.Column(0, Ui.Text("Последние встречи", 12, "text2", bold: true).With(t => t.Margin = new Thickness(8, 2, 8, 6)));
        foreach (var c in cards)
        {
            var status = new Status(quiet: false);
            status.Show(c);
            var row = Ui.Columns(8, "40 *", Ui.Text(c.Start.ToString("HH:mm"), color: "text2", wrap: false), Ui.Column(0, Ui.Text(c.Topic, wrap: false), status.View));
            var button = Ui.Plain(row, () => App.One.Open(c.Id));
            (button.HorizontalAlignment, button.HorizontalContentAlignment, button.Padding) = (HorizontalAlignment.Stretch, HorizontalAlignment.Stretch, new Thickness(8, 6, 8, 6));
            list.Children.Add(button.Named($"{c.Topic}, {c.Start:HH:mm}"));
        }

        return new Border { Child = list, Padding = new Thickness(8, 10, 8, 8), BorderBrush = Paint.Of("divider"), BorderThickness = new Thickness(0, 1, 0, 0) };
    }

    private void Order(string what, params (string, JsonNode?)[] args) => Do(async () =>
    {
        await Api.Ask(what, args);
        // трей применяет просьбу своим ходом
        await Task.Delay(150);
        await Hub.Refresh();
    });

    private async void Do(Func<Task> work)
    {
        try
        {
            await work();
        }
        catch (RecoException e)
        {
            body.Children.Insert(0, Ui.Bar("err", null, Say.Cap(e.Message) + ".").With(b => b.Margin = new Thickness(12, 12, 12, 0)));
        }
        catch (Exception e)
        {
            Hub.Fault("панель", e);
        }
    }

    public FrameworkElement Root => root;
}
