using System.Text.Json.Nodes;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;
using VirtualKey = Windows.System.VirtualKey;

namespace Reco.App;

/// <summary>Правка имени над виджетом. Сам виджет рисует <c>reco.exe</c>. Макет prototype/ui/widget.html.</summary>
/// <remarks>От щелчка мимо не закрывается: посреди созвона фокус уходит часто, а набранное имя терять нельзя.</remarks>
public sealed partial class NameCard : Window
{
    /// <summary>Заголовок окна.</summary>
    private const string Name_ = "Reco: имя встречи";

    /// <summary>Ширина из макета, точки при масштабе 100 %.</summary>
    private const int Wide = 376;

    private static readonly TimeSpan Said = TimeSpan.FromSeconds(7);
    private static readonly TimeSpan Patience = TimeSpan.FromMilliseconds(300);

    private readonly StackPanel body = new() { VerticalAlignment = VerticalAlignment.Top };
    private readonly Grid root = new();
    private readonly TextBox own = new TextBox { PlaceholderText = "Своё имя", IsSpellCheckEnabled = false }.Named("Имя встречи");
    private readonly TextBlock over = Ui.Text("Запись закрыта. Имя ещё можно поправить", 12, "text2");
    private readonly TextBlock why = Ui.Text("", 12, "text2");
    private readonly Border fault = new() { Visibility = Visibility.Collapsed };
    /// <summary>Правка: поле с кнопкой и список встреч. Поле одно на все показы, чтобы не терять набранное и фокус.</summary>
    private readonly StackPanel edit;
    private readonly StackPanel list = new() { Padding = new Thickness(4, 0, 4, 8) };
    /// <summary>Вместо правки: что сделано и «Вернуть».</summary>
    private readonly Border done = new() { Visibility = Visibility.Collapsed };
    private readonly DispatcherTimer leave = new() { Interval = Said };
    private readonly List<Button> choices = [];
    private string id = "";
    private string title = "";
    private bool attached, inWindow;
    private RectInt32 widget;
    private int turn;
    private bool above;

    public bool Open { get; private set; }

    public FrameworkElement Root => root;

    public NameCard()
    {
        Title = Name_;
        var kind = OverlappedPresenter.Create();
        (kind.IsResizable, kind.IsMaximizable, kind.IsMinimizable, kind.IsAlwaysOnTop) = (false, false, false, true);
        kind.SetBorderAndTitleBar(true, false);
        AppWindow.SetPresenter(kind);
        AppWindow.IsShownInSwitchers = false;
        if (!Rehearsal.On)
        {
            Native.HideFromCapture(Handle);
        }

        own.VerticalAlignment = VerticalAlignment.Center;
        var top = Ui.Column(8, Ui.Columns(8, "* auto", own, Ui.Push("Готово", Save, look: "accent")), over, why, fault);
        top.Padding = new Thickness(12, 12, 12, 8);
        edit = Ui.Column(0, top, list);
        body.Children.Add(edit);
        body.Children.Add(done);
        root.Background = Paint.Of("flyout");
        root.Children.Add(new ScrollViewer { Content = body, HorizontalScrollMode = ScrollMode.Disabled });
        Content = root;
        body.SizeChanged += (_, _) => Hub.Safely("имя встречи", () => Place(move: false));
        root.PreviewKeyDown += (_, e) => Hub.Safely("имя встречи", () => Key(e));
        root.ActualThemeChanged += (_, _) => Hub.Safely("тема", () =>
        {
            Paint.Follow(root.ActualTheme);
            root.Background = Paint.Of("flyout");
            over.Foreground = why.Foreground = Paint.Of("text2");
            if (Open && !leave.IsEnabled)
            {
                Load(keep: own.Text);
            }
        });
        leave.Tick += (_, _) => Hub.Safely("имя встречи", Hide);
        Hub.Ticked += Tick;
        Closed += (_, _) =>
        {
            Hub.Ticked -= Tick;
            leave.Stop();
            Open = false;
        };
    }

    private nint Handle => WinRT.Interop.WindowNative.GetWindowHandle(this);

    /// <summary>Просьба виджета: папка встречи и его место на экране, «папка,x,y,ширина,высота».</summary>
    public void Toggle(string wish)
    {
        var parts = wish.Split(',');
        if (parts.Length != 5 || !parts[1..].All(p => int.TryParse(p, out _)))
        {
            Api.Log("name_failed", new JsonObject { ["text"] = "непонятная просьба" }, "warn");
            return;
        }

        var place = parts[1..].Select(int.Parse).ToArray();
        // то же имя нажали снова: правка закрывается, как в макете
        if (Open && id == parts[0] && !leave.IsEnabled)
        {
            Hide();
            return;
        }

        leave.Stop();
        (id, widget, Open) = (parts[0], new RectInt32(place[0], place[1], place[2], place[3]), true);
        Load(keep: null);
    }

    public void Hide()
    {
        leave.Stop();
        if (!Open)
        {
            return;
        }

        Open = false;
        turn++;
        AppWindow.Hide();
        App.One.PanelHidden();
    }

    // ---------- содержимое ----------

    /// <summary>Спрашивает имя и календарь и показывает правку. <paramref name="keep"/> — уже набранное имя.</summary>
    private async void Load(string? keep)
    {
        var now = ++turn;
        try
        {
            var full = Api.Ask("events", ("id", id));
            // WinCal отвечает за миллисекунды, а зависшего ждать до пяти секунд: своё имя можно набрать и без него
            if (await Task.WhenAny(full, Task.Delay(Patience)) != full)
            {
                var brief = await Api.Ask("events", ("id", id), ("brief", true));
                if (now != turn)
                {
                    return;
                }

                Fill(brief, keep);
                Show();
                keep = title;
            }

            var all = await full;
            if (now != turn)
            {
                return;
            }

            // за время ожидания имя могли начать набирать
            var typed = AppWindow.IsVisible && keep is not null && own.Text != keep;
            Fill(all, typed ? own.Text : keep);
            if (!typed)
            {
                Show();
            }
        }
        catch (RecoException e)
        {
            if (now != turn)
            {
                return;
            }

            Fill(null, keep);
            Fault(e.Message);
            Show();
        }
        catch (Exception e)
        {
            Hub.Fault("имя встречи", e);
        }
    }

    private void Fill(JsonNode? all, string? keep)
    {
        title = all?["now"].Str("title") ?? "";
        attached = all?["now"]?["event"] is JsonObject;
        inWindow = all?["now"].Str("window") is not null;
        Draw(all);
        if (own.Text != (keep ?? title))
        {
            own.Text = keep ?? title;
        }
    }

    private void Show()
    {
        Place(move: !AppWindow.IsVisible);
        AppWindow.Show(!Rehearsal.On);
        if (!Rehearsal.On)
        {
            Activate();
            Native.SetForegroundWindow(Handle);
        }

        own.Focus(FocusState.Programmatic);
        own.SelectAll();
    }

    private void Draw(JsonNode? all)
    {
        list.Children.Clear();
        choices.Clear();
        fault.Fill(null);
        done.Fill(null);
        edit.Visibility = Visibility.Visible;
        Over();
        why.Text = all.Str("why") switch
        {
            null => "",
            "off" => "Календарь в настройках выключен. Имя можно задать своё.",
            "wait" => "Смотрю в календарь…",
            "part" => "Часть ящиков WinCal ещё не ответила, встречи могут быть не все.",
            _ => "WinCal не ответил, встреч из календаря нет. Имя можно задать своё.",
        };
        why.Visibility = why.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        var now = all?["now"];
        foreach (var (key, head) in new[] { ("live", "Сейчас в календаре"), ("near", "Рядом по времени") })
        {
            var events = all.List(key).ToList();
            if (events.Count == 0)
            {
                continue;
            }

            list.Children.Add(Ui.Text(head, 12, "text2", bold: true).With(t => t.Margin = new Thickness(8, 6, 8, 4)));
            foreach (var e in events)
            {
                list.Children.Add(Event(e, !now.Is("own") && Same(e, now?["event"])));
            }
        }

        if (now?["event"] is JsonObject)
        {
            var none = Ui.Columns(8, "16 *", Ui.Icon(Glyph.X, 12, "text2"), Ui.Text("Этой встречи нет в календаре", wrap: false));
            list.Children.Add(Choice(none, "Этой встречи нет в календаре", () => Change("Встреча больше не связана с календарём", ("event", null))));
        }

        list.Visibility = list.Children.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private static bool Same(JsonNode a, JsonNode? b) => a.Str("event_title") == b.Str("event_title") && a.Num("start") == b.Num("start");

    private Button Event(JsonNode e, bool on)
    {
        static DateTime At(double ms) => DateTimeOffset.FromUnixTimeMilliseconds((long)ms).LocalDateTime;
        var name = e.Str("event_title") ?? "";
        var people = e.List("attendees").Select(p => p.ToString()).ToList();
        var about = $"до {At(e.Num("end")):HH:mm}" + (people.Count > 0 ? ", " + Say.People(people) : "");
        var row = Ui.Columns(8, "44 * 16", Ui.Text($"{At(e.Num("start")):HH:mm}", color: "text2", wrap: false),
            Ui.Column(0, Ui.Text(name, lines: 2), Ui.Text(about, 12, "text2", wrap: false)), on ? Ui.Icon(Glyph.Check, 14).With(i => i.VerticalAlignment = VerticalAlignment.Top) : null);
        var button = Choice(row, $"{name}, {At(e.Num("start")):HH:mm}", () => Change("Имя и участники взяты из календаря", ("event", e.DeepClone())));
        if (on)
        {
            button.Background = Paint.Of("selected");
        }

        return button;
    }

    private Button Choice(FrameworkElement row, string name, Action act)
    {
        var button = Ui.Plain(row, act);
        (button.HorizontalAlignment, button.HorizontalContentAlignment, button.Padding) = (HorizontalAlignment.Stretch, HorizontalAlignment.Stretch, new Thickness(8, 6, 8, 6));
        choices.Add(button);
        return button.Named(name);
    }

    private void Fault(string text) => fault.Fill(Ui.Bar("err", null, Say.Cap(text) + "."));

    // ---------- правка ----------

    private void Save()
    {
        var name = string.Join(' ', own.Text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries));
        if (name == title)
        {
            Hide();
            return;
        }

        Change(name.Length > 0 ? "Имя сохранено" : attached ? "Имя снова из календаря" : inWindow ? "Имя снова из окна созвона" : "Имя убрано", ("title", name));
    }

    private async void Change(string said, (string Key, JsonNode? Value) what)
    {
        var (now, meeting) = (turn, id);
        try
        {
            var work = Api.Ask("choose", ("id", meeting), what);
            await Acts.Keep(work);
            if (now == turn)
            {
                Done(said, meeting, await work);
            }
        }
        catch (RecoException e)
        {
            Fault(e.Message);
        }
        catch (Exception e)
        {
            Hub.Fault("имя встречи", e);
        }
    }

    /// <summary>Имя сохранено. Ещё несколько секунд его можно вернуть.</summary>
    private void Done(string said, string meeting, JsonNode? was)
    {
        turn++;
        choices.Clear();
        edit.Visibility = Visibility.Collapsed;
        var back = Ui.Push("Вернуть", () => Back(meeting, was));
        done.Fill(Ui.Columns(8, "* auto", Ui.Text(said).With(t => t.VerticalAlignment = VerticalAlignment.Center), back).With(g => g.Padding = new Thickness(16, 8, 8, 8)));
        leave.Start();
    }

    private async void Back(string meeting, JsonNode? was)
    {
        try
        {
            await Acts.Keep(Api.Ask("unchoose", ("id", meeting), ("was", was?.DeepClone())));
            Hide();
        }
        catch (RecoException e)
        {
            done.Fill(Ui.Bar("err", null, Say.Cap(e.Message) + "."));
        }
        catch (Exception e)
        {
            Hub.Fault("имя встречи", e);
        }
    }

    private void Tick()
    {
        if (Open)
        {
            Over();
        }
    }

    /// <summary>Запись могла закрыться, пока имя набирают.</summary>
    private void Over()
    {
        var goes = Hub.State is null || Hub.State.List("calls").Any(c => c.Str("folder") == id);
        over.Visibility = goes ? Visibility.Collapsed : Visibility.Visible;
    }

    // ---------- клавиши и место ----------

    private void Key(KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            Hide();
        }
        else if (e.Key == VirtualKey.Enter && own.FocusState != FocusState.Unfocused)
        {
            e.Handled = true;
            Save();
        }
        else if (e.Key is VirtualKey.Down or VirtualKey.Up && choices.Count > 0)
        {
            var at = own.FocusState != FocusState.Unfocused ? -1 : choices.FindIndex(c => c.FocusState != FocusState.Unfocused);
            var to = Math.Min(choices.Count - 1, at + (e.Key == VirtualKey.Down ? 1 : -1));
            e.Handled = true;
            _ = to < 0 ? own.Focus(FocusState.Keyboard) : choices[to].Focus(FocusState.Keyboard);
        }
    }

    /// <summary>Над панелью задач, у её левого края. Если выше виджета места нет — под ним.
    /// <paramref name="move"/> — окно только открывается, дальше меняется лишь его высота.</summary>
    private void Place(bool move)
    {
        if (!Open)
        {
            return;
        }

        var area = DisplayArea.GetFromRect(widget, DisplayAreaFallback.Nearest).WorkArea;
        // окно сначала переезжает на нужный экран: масштаб у экранов бывает разный
        if (move)
        {
            AppWindow.Move(new PointInt32(widget.X, widget.Y));
        }

        var scale = Native.GetDpiForWindow(Handle) / 96.0;
        body.Measure(new Windows.Foundation.Size(Wide, double.PositiveInfinity));
        var (gap, wide) = ((int)(12 * scale), (int)(Wide * scale));
        // виджет стоит в панели задач, а правка — над ней
        var top = Math.Min(widget.Y, area.Y + area.Height);
        var (under, over_) = (area.Y + area.Height - widget.Y - widget.Height - 2 * gap, top - area.Y - 2 * gap);
        var need = (int)Math.Ceiling(body.DesiredSize.Height * scale);
        if (move)
        {
            above = need > under && over_ > under;
        }

        var was = AppWindow.Size.Height;
        Native.Fit(this, wide, Math.Min(need, Math.Max(above ? over_ : under, gap)));
        if (move)
        {
            // у окна есть невидимая рамка по бокам и снизу: ровняем по тому, что видно
            var (size, inside) = (AppWindow.Size, Native.ClientSize(Handle));
            var x = Math.Clamp(widget.X, area.X + gap, Math.Max(area.X + gap, area.X + area.Width - inside.Width - gap)) - (size.Width - inside.Width) / 2;
            var y = above ? top - gap - inside.Height : widget.Y + widget.Height + gap;
            AppWindow.Move(Rehearsal.On ? new PointInt32(-20_000, 0) : new PointInt32(x, y));
        }
        else if (above && AppWindow.Size.Height != was)
        {
            // окно над виджетом растёт вверх
            AppWindow.Move(new PointInt32(AppWindow.Position.X, AppWindow.Position.Y + was - AppWindow.Size.Height));
        }
    }
}
