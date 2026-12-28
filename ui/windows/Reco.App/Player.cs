using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.Foundation;
using VirtualKey = Windows.System.VirtualKey;

namespace Reco.App;

/// <summary>Проигрыватель под встречей: управление слева, дорожки по людям справа.</summary>
public sealed partial class Player
{
    private const int Lanes = 4;
    private const double Tall = 19, Gap = 2;
    private static readonly double[] Rates = [1, 1.25, 1.5, 2];

    private readonly MeetingView meeting;
    private readonly Grid grid = new() { ColumnSpacing = 16, Padding = new Thickness(16, 8, 20, 8) };
    private readonly StackPanel control = new() { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
    private readonly StackPanel names = new() { Spacing = Gap, VerticalAlignment = VerticalAlignment.Center };
    private readonly Track track;
    private readonly TextBlock time = Ui.Text("", 12, wrap: false);
    private readonly List<(double Mic, double Call)> live = [];
    private FontIcon? sign;
    private TextBlock? state;
    private bool closing;
    private bool narrow, tabs, open, loaded;
    private long grace;
    private double rate = 1;
    private (double, double) peak;
    private long stamp;

    public Border View { get; }

    public double At { get; private set; }

    public bool On { get; private set; }

    public Player(MeetingView meeting)
    {
        this.meeting = meeting;
        track = new Track(this);
        foreach (var width in new[] { new GridLength(148), GridLength.Auto, new GridLength(1, GridUnitType.Star) })
        {
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = width });
        }

        Grid.SetColumn(names, 1);
        Grid.SetColumn(track, 2);
        grid.Children.Add(control);
        grid.Children.Add(names);
        grid.Children.Add(track);
        View = new Border { Child = grid, BorderBrush = Paint.Of("divider"), BorderThickness = new Thickness(0, 1, 0, 0) };
    }

    private Card Card => meeting.Card;

    private bool Recording => Card.Look == Look.Recording;

    public double Total => meeting.Data?.Length ?? Math.Max(1, Card.Seconds);

    public void Fit(bool narrowNow, bool tabsNow)
    {
        if ((narrow, tabs) == (narrowNow, tabsNow) && control.Children.Count > 0)
        {
            return;
        }

        (narrow, tabs) = (narrowNow, tabsNow);
        grid.ColumnDefinitions[0].Width = new GridLength(narrow ? 88 : tabs ? 128 : 148);
        grid.ColumnSpacing = narrow ? 8 : 12;
        grid.Padding = narrow ? new Thickness(8, 8, 12, 8) : new Thickness(12, 8, 20, 8);
        names.Width = narrow ? 164 : tabs ? 180 : 192;
        Show();
    }

    // ---------- дорожки ----------

    /// <summary>Собеседники, самые говорящие сначала. Голоса одного человека складываются, в списке первый из них.</summary>
    private static List<string> ByTalk(Meeting m)
    {
        var talk = m.Lines.GroupBy(l => m.Lead(l.Who)).ToDictionary(g => g.Key, g => g.Sum(l => l.End - l.Start));
        return [.. m.Voices.Select(v => m.Lead(v.Id)).Distinct().OrderByDescending(id => talk.GetValueOrDefault(id))];
    }

    /// <summary>Кого не видно, пока дорожки свёрнуты.</summary>
    public List<string> Folded(Meeting m)
    {
        var all = ByTalk(m);
        return open || all.Count + 1 <= Lanes ? [] : all[(Lanes - 2)..];
    }

    public void Show()
    {
        Controls();
        names.Children.Clear();
        NewSayers("lanes");
        if (Recording || meeting.Data is null || meeting.Data.Lines.Count == 0)
        {
            foreach (var (glyph, name) in new[] { (Glyph.Mic, "Микрофон"), (Glyph.Volume, "Звонок") })
            {
                names.Children.Add(Ui.Row(6, Ui.Icon(glyph, 14, "text3"), Ui.Text(name, wrap: false)).With(r => r.Height = Tall));
            }

            track.Height = 2 * Tall + Gap;
            if (Recording)
            {
                track.Live(live);
            }
            else
            {
                Wave();
            }

            return;
        }

        var m = meeting.Data;
        var others = ByTalk(m);
        var rest = Folded(m);
        var all = Math.Max(.1, m.Lines.Sum(l => l.End - l.Start));
        var rows = new List<(string Color, Func<Line, bool> Has)>();
        void Add(FrameworkElement name, string? color, Func<Line, bool> has)
        {
            var part = m.Lines.Where(has).Sum(l => l.End - l.Start) / all;
            var percent = color is null ? null : Ui.Text($"{part * 100:0} %", 12, "text2", wrap: false).With(t => t.VerticalAlignment = VerticalAlignment.Center);
            name.VerticalAlignment = VerticalAlignment.Center;
            names.Children.Add(Ui.Columns(6, "* auto", name, percent).With(r => r.Height = Tall));
            rows.Add((color ?? "", has));
        }

        Add(Lane("me"), "me", l => l.Who == "me");
        foreach (var id in others.Take(others.Count - rest.Count))
        {
            Add(Lane(id), Paint.Voice(id), l => m.Lead(l.Who) == id);
        }

        if (others.Count + 1 > Lanes)
        {
            var text = rest.Count > 0 ? $"Ещё {Say.Count(rest.Count, "человек", "человека", "человек")}" : "Свернуть";
            var more = Ui.Plain(Ui.Row(6, Ui.Icon(rest.Count > 0 ? Glyph.Down : Glyph.Up, 12, "text2"), Ui.Text(text, color: "text2", wrap: false)), () => { open = !open; Show(); });
            more.HorizontalAlignment = HorizontalAlignment.Left;
            Add(more.Named(text), rest.Count > 0 ? "rest" : null, l => rest.Contains(m.Lead(l.Who)));
        }

        track.Height = rows.Count * (Tall + Gap) - Gap;
        track.Talk(m, rows, Total);
        track.Head(At / Total);
    }

    private async void Wave()
    {
        try
        {
            var wave = Card.Sound ? await Api.Run("wave", ("id", Card.Id), ("n", 400)) : null;
            var tracks = wave.List("tracks").ToList();
            static List<double> Of(JsonNode? n) => [.. n.Items().Select(v => Json.Of(v) / 100)];
            var both = wave?["tracks"] as JsonArray;
            track.Wave(Of(both?[0]), Of(both?.Count > 1 ? both[1] : null));
            track.Head(At / Total);
        }
        catch (Exception e)
        {
            Hub.Fault("волна", e);
        }
    }

    // ---------- управление ----------

    private void Controls()
    {
        control.Children.Clear();
        (sign, state) = (null, null);
        if (Recording)
        {
            closing = Closing.On(Status.Call(Card.Id));
            state = Ui.Text(closing ? "" : "Пишется", 12, closing ? "text2" : "rec", wrap: false);
            control.Children.Add(Ui.Row(6, closing ? Status.Over() : Status.Dot(), state));
            return;
        }

        if (!Card.Sound)
        {
            control.Children.Add(Ui.Columns(6, "auto *", Ui.Icon(Glyph.NoSound, 14, "text2").With(i => i.VerticalAlignment = VerticalAlignment.Top), Ui.Text(Card.Imported ? "Звука нет" : "Звук удалён", 12, "text2")));
            return;
        }

        sign = Ui.Icon(On ? Glyph.Pause : Glyph.Play, 16, "onaccent");
        var play = new Button { Width = 36, Height = 32, Padding = new Thickness(0), Content = sign };
        if (Ui.Known("AccentButtonStyle") is { } accent)
        {
            play.Style = accent;
        }

        play.Click += (_, _) => Hub.Safely("слушать", Toggle);
        play.Named("Слушать (Ctrl+Пробел)", tip: true);
        var speed = Ui.Plain(Ui.Text(Rate, wrap: false), Faster);
        (speed.MinWidth, speed.Height, speed.Padding) = (44, 32, new Thickness(6, 0, 6, 0));
        speed.Named("Скорость", tip: true);
        control.Children.Add(narrow ? Ui.Row(2, play, speed) : Ui.Row(2, Ui.Tool(Glyph.Back10, "На 10 секунд назад", () => Seek(At - 10)), play, speed));
        time.Margin = new Thickness(8, 0, 0, 0);
        Ui.Move(time, control);
        Time();
        if (!tabs && !narrow && Hub.Settings?["keep_audio_days"] is JsonValue days)
        {
            control.Children.Add(Ui.Text($"Звук до {Say.DayMonth(Card.Start.AddDays(Json.Of(days)))}", 12, "text3", wrap: false).With(t => t.Margin = new Thickness(8, 0, 0, 0)));
        }
    }

    private string Rate => rate.ToString("0.##", System.Globalization.CultureInfo.GetCultureInfo("ru-RU")) + "×";

    private void Time() => time.Text = narrow ? Say.Clock(At) : $"{Say.Clock(At)} из {Say.Clock(Total)}";

    private void Faster()
    {
        rate = Rates[(Array.IndexOf(Rates, rate) + 1) % Rates.Length];
        Api.Call("rate", ("rate", rate));
        Controls();
    }

    public void Toggle()
    {
        if (saying is not null)
        {
            EndSaying();
        }
        else
        {
            Run(At, !On);
        }
    }

    public void PlayFrom(double at) => Run(at, true);

    public void Seek(double at) => Run(at, On);

    private void Run(double at, bool on)
    {
        DropSaying();
        Start(at, on);
    }

    private void Start(double at, bool on)
    {
        if (Recording || Held)
        {
            return;
        }

        At = Math.Clamp(at, 0, Math.Max(0, Total - .5));
        if (Card.Sound)
        {
            if (!loaded)
            {
                loaded = true;
                Api.Call("load", ("id", Card.Id), ("at", At));
                Api.Call("rate", ("rate", rate));
            }
            else
            {
                Api.Call("seek", ("at", At));
            }

            if (on != On)
            {
                Api.Call("play", ("on", on));
            }

            On = on;
            grace = Environment.TickCount64 + 700;
        }

        Shown();
        meeting.Clock(On);
    }

    /// <summary>Сверяется с настоящим проигрывателем.</summary>
    public void Follow()
    {
        if (On && loaded)
        {
            var deck = Api.Call("deck");
            if (deck.Str("error") is { } error)
            {
                (On, loaded) = (false, false);
                Api.Log("sound", new JsonObject { ["text"] = error }, "error");
                meeting.Say_($"Звук не проигрывается: {error}");
            }
            else if (deck.Is("on"))
            {
                At = deck.Num("at");
            }
            else if (Environment.TickCount64 > grace)
            {
                (On, At) = (false, deck.Num("at") >= Total - 1 ? 0 : deck.Num("at"));
            }
        }

        if (saying is { } s && (!On || At >= s.To))
        {
            EndSaying();
            return;
        }

        Shown();
    }

    private void Shown()
    {
        if (sign is not null)
        {
            sign.Glyph = On ? Glyph.Pause : Glyph.Play;
        }

        Time();
        track.Head(At / Total);
    }

    /// <summary>Пока идёт запись, дорожки растут справа.</summary>
    public void Tick()
    {
        if (!Recording || Status.Call(Card.Id) is not { } call)
        {
            return;
        }

        if (Closing.On(call) != closing)
        {
            Controls();
        }

        if (closing && state is not null)
        {
            state.Text = $"Закрою через {Closing.Left(call)}";
        }

        var levels = call.List("levels").Select(l => Json.Of(l)).ToList();
        if (levels.Count == 2)
        {
            peak = (Math.Max(peak.Item1, levels[0]), Math.Max(peak.Item2, levels[1]));
        }

        if (Environment.TickCount64 - stamp >= 450)
        {
            stamp = Environment.TickCount64;
            live.Add(peak);
            peak = default;
            if (live.Count > 700)
            {
                live.RemoveRange(0, 100);
            }

            track.Live(live);
        }
    }

    /// <summary>Файлы встречи сейчас переезжают: включённый звук помешал бы.</summary>
    public bool Held { get; set; }

    public void Close()
    {
        if (loaded)
        {
            Api.Call("close");
            loaded = false;
        }

        (On, saying) = (false, null);
    }

    // ---------- нажатия на дорожки ----------

    public void Touch(double part, bool first, bool last)
    {
        if (Recording)
        {
            return;
        }

        var at = part * Total;
        if (first && meeting.Data?.Lines is { Count: > 0 } lines && lines.FindLastIndex(l => l.Start <= at) is >= 0 and var i && at > lines[i].End && i + 1 < lines.Count && lines[i + 1].Start - at < Total * .004)
        {
            // край отрезка узкий: нажатие чуть раньше фразы — это нажатие на фразу
            at = lines[i + 1].Start;
        }

        if (first || last)
        {
            Seek(at);
        }
        else
        {
            At = at;
            Shown();
        }

        if (last && meeting.Data is { Lines.Count: > 0 })
        {
            meeting.PointAt(At);
        }
    }

    public string? Hint(double part, double y)
    {
        if (Recording || meeting.Data is not { Lines.Count: > 0 } m)
        {
            return Recording ? null : Say.Clock(part * Total);
        }

        var at = part * Total;
        var line = m.Lines.FindLast(l => l.Start <= at && at <= l.End);
        return line is null ? Say.Clock(at) : $"{Say.Clock(line.Start)} {m.Name(line.Who)}: {(line.Text.Length > 90 ? line.Text[..90] + "…" : line.Text)}";
    }
}

/// <summary>Полосы дорожек. Рисует одной фигурой на дорожку: отрезков бывают сотни.</summary>
public sealed partial class Track : UserControl
{
    private readonly Player player;
    private readonly Canvas canvas = new() { Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent) };
    private readonly Rectangle head = new() { Width = 2, RadiusX = 1, RadiusY = 1 };
    private readonly ToolTip tip = new() { Placement = Microsoft.UI.Xaml.Controls.Primitives.PlacementMode.Mouse, MaxWidth = 420 };
    private readonly List<RectangleGeometry> played = [];
    private Action? draw;
    private double part;
    private bool down;

    public Track(Player player)
    {
        this.player = player;
        Content = canvas;
        IsTabStop = true;
        UseSystemFocusVisuals = true;
        HorizontalContentAlignment = HorizontalAlignment.Stretch;
        VerticalAlignment = VerticalAlignment.Center;
        this.Named("Место в записи");
        ToolTipService.SetToolTip(canvas, tip);
        SizeChanged += (_, _) => Hub.Safely("дорожки", () => draw?.Invoke());
        canvas.PointerPressed += (_, e) => Hub.Safely("дорожки", () =>
        {
            down = canvas.CapturePointer(e.Pointer);
            Focus(FocusState.Pointer);
            player.Touch(Part(e), first: true, last: false);
        });
        canvas.PointerMoved += (_, e) => Hub.Safely("дорожки", () =>
        {
            if (down)
            {
                player.Touch(Part(e), first: false, last: false);
            }
            else
            {
                tip.Content = player.Hint(Part(e), e.GetCurrentPoint(canvas).Position.Y);
                tip.IsEnabled = tip.Content is not null;
            }
        });
        canvas.PointerReleased += (_, e) => Hub.Safely("дорожки", () =>
        {
            if (down)
            {
                down = false;
                canvas.ReleasePointerCapture(e.Pointer);
                player.Touch(Part(e), first: false, last: true);
            }
        });
        canvas.PointerCaptureLost += (_, _) => down = false;
        KeyDown += (_, e) =>
        {
            if (e.Key is VirtualKey.Left or VirtualKey.Right)
            {
                e.Handled = true;
                Hub.Safely("дорожки", () => player.Touch(Math.Clamp(part + (e.Key == VirtualKey.Left ? -10 : 10) / player.Total, 0, 1), first: false, last: true));
            }
        };
    }

    private double Part(PointerRoutedEventArgs e) => ActualWidth <= 0 ? 0 : Math.Clamp(e.GetCurrentPoint(canvas).Position.X / ActualWidth, 0, 1);

    public void Head(double at)
    {
        part = Math.Clamp(at, 0, 1);
        var x = part * ActualWidth;
        head.Visibility = part > 0 ? Visibility.Visible : Visibility.Collapsed;
        head.Height = Math.Max(0, ActualHeight);
        head.Fill = Paint.Of("text");
        Canvas.SetLeft(head, Math.Max(0, x - 1));
        played.ForEach(p => p.Rect = new Rect(0, 0, Math.Max(0, x), Math.Max(1, ActualHeight)));
    }

    private void Clear()
    {
        canvas.Children.Clear();
        played.Clear();
    }

    private void Finish()
    {
        canvas.Children.Add(head);
        Head(part);
    }

    private static Microsoft.UI.Xaml.Shapes.Path Shape(IEnumerable<Rect> parts, string color, double opacity = 1)
    {
        var all = new GeometryGroup { FillRule = FillRule.Nonzero };
        foreach (var r in parts)
        {
            all.Children.Add(new RectangleGeometry { Rect = r });
        }

        return new Microsoft.UI.Xaml.Shapes.Path { Data = all, Fill = Paint.Of(color), Opacity = opacity, IsHitTestVisible = false };
    }

    /// <summary>Кто когда говорил: по дорожке на человека.</summary>
    public void Talk(Meeting m, List<(string Color, Func<Line, bool> Has)> rows, double total)
    {
        draw = () =>
        {
            Clear();
            var w = ActualWidth;
            if (w <= 0)
            {
                return;
            }

            for (var i = 0; i < rows.Count; i++)
            {
                var top = i * 21.0;
                if (rows[i].Color.Length == 0)
                {
                    continue;
                }

                var back = new Rectangle { Width = w, Height = 19, RadiusX = 3, RadiusY = 3, Fill = Paint.Of("hover"), IsHitTestVisible = false };
                Canvas.SetTop(back, top);
                canvas.Children.Add(back);
                var parts = new List<Rect>();
                foreach (var l in m.Lines.Where(rows[i].Has))
                {
                    var (a, b) = (l.Start / total * w, Math.Max(l.Start / total * w + 1.5, l.End / total * w));
                    if (parts.Count > 0 && a - parts[^1].Right < .75)
                    {
                        // соседние отрезки сливаются на экране, рисовать их порознь незачем
                        parts[^1] = new Rect(parts[^1].X, top + 3, Math.Max(parts[^1].Width, b - parts[^1].X), 13);
                    }
                    else
                    {
                        parts.Add(new Rect(a, top + 3, b - a, 13));
                    }
                }

                canvas.Children.Add(Shape(parts, rows[i].Color, .82));
            }

            Finish();
        };
        draw();
    }

    /// <summary>Две дорожки до расшифровки: микрофон вверх, звонок вниз.</summary>
    public void Wave(List<double> mic, List<double> call)
    {
        draw = () =>
        {
            Clear();
            var (w, h) = (ActualWidth, Math.Max(ActualHeight, 1));
            if (w <= 0)
            {
                return;
            }

            foreach (var opacity in new[] { .42, 1 })
            {
                foreach (var shape in Bars(mic, call, w, h, 0))
                {
                    shape.Opacity = opacity;
                    canvas.Children.Add(shape);
                    if (opacity == 1)
                    {
                        // сыгранное ярче
                        shape.Clip = new RectangleGeometry();
                        played.Add(shape.Clip);
                    }
                }
            }

            Finish();
        };
        draw();
    }

    public void Live(List<(double Mic, double Call)> all)
    {
        draw = () =>
        {
            Clear();
            var (w, h) = (ActualWidth, Math.Max(ActualHeight, 1));
            var n = Math.Min(all.Count, (int)(w / 4));
            if (w <= 0 || n == 0)
            {
                return;
            }

            var last = all[^n..];
            foreach (var shape in Bars([.. last.Select(l => Loud(l.Mic))], [.. last.Select(l => Loud(l.Call))], n * 4, h, w - n * 4))
            {
                canvas.Children.Add(shape);
            }
        };
        draw();
    }

    /// <summary>Уровень так, как его слышно: тихая речь тоже видна.</summary>
    public static double Loud(double level) => level <= 0 ? 0 : Math.Clamp((20 * Math.Log10(level) + 60) / 57, 0, 1);

    private static IEnumerable<Microsoft.UI.Xaml.Shapes.Path> Bars(List<double> up, List<double> down, double w, double h, double left)
    {
        var (n, mid) = (Math.Max(1, (int)(w / 4)), h / 2);
        List<Rect> One(List<double> all, bool top)
        {
            var parts = new List<Rect>();
            for (var i = 0; i < n && all.Count > 0; i++)
            {
                var (a, b) = (i * all.Count / n, Math.Max(i * all.Count / n + 1, (i + 1) * all.Count / n));
                var tall = Math.Max(1, all.Skip(a).Take(b - a).Max() * (mid - 2));
                parts.Add(new Rect(left + i * 4, top ? mid - 1 - tall : mid + 1, 2.4, tall));
            }

            return parts;
        }

        yield return Shape(One(up, true), "me");
        yield return Shape(One(down, false), "s2");
    }
}
