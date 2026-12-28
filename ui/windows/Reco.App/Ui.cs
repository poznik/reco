using System.Runtime.CompilerServices;
using System.Text.Json.Nodes;
using Microsoft.UI;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.UI;

namespace Reco.App;

/// <summary>Цвета макета (prototype/ui/assets/fluent.css): светлая тема и тёмная.</summary>
public static class Paint
{
    private static readonly Dictionary<string, (string Light, string Dark)> Colors_ = new()
    {
        ["mica"] = ("eff2f7", "1c1f25"), ["layer"] = ("f9fafc", "262930"), ["card"] = ("ffffffb3", "ffffff0d"),
        ["stroke"] = ("0000000f", "00000019"), ["divider"] = ("00000014", "ffffff15"),
        ["text"] = ("000000e4", "ffffff"), ["text2"] = ("0000009e", "ffffffc9"), ["text3"] = ("0000008f", "ffffff9c"),
        ["hover"] = ("0000000a", "ffffff0f"), ["selected"] = ("0000000d", "ffffff14"), ["strong"] = ("00000072", "ffffff8b"),
        ["track"] = ("00000029", "ffffff12"), ["accent"] = ("005fb8", "60cdff"), ["accenttext"] = ("003e92", "99ebff"),
        ["onaccent"] = ("ffffff", "000000"), ["soft"] = ("005fb814", "60cdff1f"),
        ["critical"] = ("c42b1c", "ff99a4"), ["criticalbg"] = ("fde7e9", "442726"), ["caution"] = ("9d5d00", "fce100"),
        ["cautionbg"] = ("fff4ce", "433519"), ["success"] = ("0f7b0f", "6ccb5f"), ["successbg"] = ("dff6dd", "2f3a22"),
        ["info"] = ("f4f6fa", "30343c"), ["rec"] = ("c42b1c", "ff6b5e"), ["onrec"] = ("ffffff", "000000"),
        ["flyout"] = ("fbfbfd", "2f3239"), ["mark"] = ("ffe58a", "7a5f00"), ["marktext"] = ("000000e4", "ffffff"),
        ["me"] = ("005fb8", "60cdff"), ["s1"] = ("8143b8", "d3adf7"), ["s2"] = ("0b7069", "66d3c8"), ["s3"] = ("a2490d", "f5b27d"),
        ["s4"] = ("9a2f66", "f5a3cb"), ["s5"] = ("56680a", "c9d870"), ["s6"] = ("4a55b0", "aeb7ff"), ["s7"] = ("74543a", "dcbd9f"),
        ["s8"] = ("28703f", "8fdca6"), ["rest"] = ("0000007a", "ffffff8c"),
    };

    private static readonly Dictionary<string, SolidColorBrush> Made = [];

    public static bool Dark { get; private set; }

    public static void Follow(ElementTheme theme)
    {
        var dark = theme == ElementTheme.Dark;
        if (dark != Dark)
        {
            Dark = dark;
            Made.Clear();
        }
    }

    public static Color Color(string name)
    {
        var (light, dark) = Colors_[name];
        var n = Convert.ToUInt32((Dark ? dark : light).PadRight(8, 'f'), 16);
        return ColorHelper.FromArgb((byte)n, (byte)(n >> 24), (byte)(n >> 16), (byte)(n >> 8));
    }

    public static SolidColorBrush Of(string name) => Made.TryGetValue(name, out var brush) ? brush : Made[name] = new SolidColorBrush(Color(name));

    /// <summary>Цвет говорящего: «me», номер голоса или все собеседники вместе.</summary>
    public static string Voice(string who) => who == "me" ? "me" : int.TryParse(who, out var n) ? $"s{(n - 1 + 80) % 8 + 1}" : "s2";
}

/// <summary>Значки Segoe Fluent Icons, те же, что в макете.</summary>
public static class Glyph
{
    public const string Search = "\uE721", Settings = "\uE713", More = "\uE712", Trash = "\uE74D", Copy = "\uE8C8", Edit = "\uE70F",
        X = "\uE711", Check = "\uE73E", Down = "\uE70D", Up = "\uE70E", Back = "\uE72B", Play = "\uF5B0", Pause = "\uE769", Stop = "\uEE95",
        Mic = "\uE720", Volume = "\uE767", Refresh = "\uE72C", Calendar = "\uE787", People = "\uE716", Person = "\uE77B", Folder = "\uE8B7",
        OpenFolder = "\uE838", Download = "\uE896", Warn = "\uE7BA", Error = "\uE783", Ok = "\uE930", History = "\uE81C", Export = "\uEDE1",
        Add = "\uE710", Headphones = "\uE7F6", Key = "\uE8D7", Pc = "\uE977", Code = "\uE943", Disk = "\uEDA2", Back10 = "\uED3C",
        Swap = "\uE8AB", List = "\uE8FD", Text = "\uE8D2", Wifi = "\uF384", Page = "\uE7C3", Quiet = "\uE708", Pane = "\uE8A0",
        NoSound = "\uE74F", Cut = "\uE8C6", Merge = "\uEA3C", Info = "\uE946", Import = "\uE8B5", Talk = "\uE8BD";
}

/// <summary>Кирпичики экранов.</summary>
public static class Ui
{
    private static readonly FontFamily Icons = new("Segoe Fluent Icons, Segoe MDL2 Assets");
    private static readonly FontFamily Display = new("Segoe UI Variable Display, Segoe UI");
    public static readonly FontFamily Mono = new("Cascadia Mono, Consolas");

    public static Style Flat => Application.Current.Resources["Flat"].As<Style>();

    public static Style? Known(string key) => Application.Current.Resources.TryGetValue(key, out var style) ? style.As<Style>() : null;

    public static TextBlock Text(string text, double size = 14, string color = "text", bool bold = false, bool wrap = true, int lines = 0) => new()
    {
        Text = text,
        FontSize = size,
        LineHeight = size switch { <= 12 => 16, 14 => 20, 18 => 24, 20 => 28, 28 => 36, 40 => 48, _ => size * 1.4 },
        FontWeight = bold ? FontWeights.SemiBold : FontWeights.Normal,
        FontFamily = size >= 20 ? Display : FontFamily.XamlAutoFontFamily,
        Foreground = Paint.Of(color),
        TextWrapping = wrap ? TextWrapping.Wrap : TextWrapping.NoWrap,
        TextTrimming = lines > 0 || !wrap ? TextTrimming.CharacterEllipsis : TextTrimming.None,
        MaxLines = lines,
    };

    /// <summary>Название со ссылкой на сайт, открывается в браузере.</summary>
    public static TextBlock Link(string text, string site)
    {
        var link = new Hyperlink { NavigateUri = new Uri(site), Foreground = Paint.Of("accenttext") };
        link.Inlines.Add(new Run { Text = text });
        ToolTipService.SetToolTip(link, site);
        link.Click += (_, _) => Api.Log("link", new JsonObject { ["site"] = site });
        var block = Text("");
        block.Inlines.Add(link);
        return block;
    }

    public static TextBlock Title(string text) => Text(text, 28, bold: true);

    public static TextBlock Head(string text) => new() { Text = text, FontSize = 14, LineHeight = 20, FontWeight = FontWeights.SemiBold, Foreground = Paint.Of("text"), Margin = new Thickness(0, 20, 0, 2) };

    /// <summary>Подсвечивает найденное.</summary>
    public static TextBlock Mark(this TextBlock block, string query)
    {
        var (text, q) = (Say.Fold(block.Text), Say.Fold(query.Trim()));
        block.TextHighlighters.Clear();
        if (q.Length == 0)
        {
            return block;
        }

        var marks = new TextHighlighter { Background = Paint.Of("mark"), Foreground = Paint.Of("marktext") };
        for (var at = text.IndexOf(q, StringComparison.Ordinal); at >= 0; at = text.IndexOf(q, at + q.Length, StringComparison.Ordinal))
        {
            marks.Ranges.Add(new TextRange(at, q.Length));
        }

        if (marks.Ranges.Count > 0)
        {
            block.TextHighlighters.Add(marks);
        }

        return block;
    }

    public static FontIcon Icon(string glyph, double size = 16, string color = "text") => new() { Glyph = glyph, FontSize = size, FontFamily = Icons, Foreground = Paint.Of(color) };

    public static StackPanel Row(double gap, params UIElement?[] items) => Stack(Orientation.Horizontal, gap, items);

    public static StackPanel Column(double gap, params UIElement?[] items) => Stack(Orientation.Vertical, gap, items);

    private static StackPanel Stack(Orientation way, double gap, UIElement?[] items)
    {
        var panel = new StackPanel { Orientation = way, Spacing = gap };
        foreach (var item in items)
        {
            if (item is null)
            {
                continue;
            }

            if (way == Orientation.Horizontal && item is FrameworkElement e)
            {
                e.VerticalAlignment = VerticalAlignment.Center;
            }

            panel.Children.Add(item);
        }

        return panel;
    }

    /// <summary>Колонки: «auto», «*» или ширина.</summary>
    public static Grid Columns(double gap, string widths, params UIElement?[] items)
    {
        var grid = new Grid { ColumnSpacing = gap };
        foreach (var w in widths.Split(' '))
        {
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = Size(w) });
        }

        for (var i = 0; i < items.Length; i++)
        {
            if (items[i] is { } item)
            {
                Grid.SetColumn((FrameworkElement)item, i);
                grid.Children.Add(item);
            }
        }

        return grid;
    }

    /// <summary>Содержимое страницы: слева и не шире строки, которую удобно читать.</summary>
    public static Grid Page(UIElement item, double most)
    {
        var grid = Columns(0, "1000* 1*", item);
        grid.ColumnDefinitions[0].MaxWidth = most;
        return grid;
    }

    /// <summary>Ставит содержимое в место, которое без него не видно и отступов не оставляет.</summary>
    public static void Fill(this Border place, UIElement? item)
    {
        place.Child = item;
        place.Visibility = item is null ? Visibility.Collapsed : Visibility.Visible;
    }

    public static Grid Rows(string heights, params UIElement?[] items)
    {
        var grid = new Grid();
        foreach (var h in heights.Split(' '))
        {
            grid.RowDefinitions.Add(new RowDefinition { Height = Size(h) });
        }

        for (var i = 0; i < items.Length; i++)
        {
            if (items[i] is { } item)
            {
                Grid.SetRow((FrameworkElement)item, i);
                grid.Children.Add(item);
            }
        }

        return grid;
    }

    private static GridLength Size(string s) => s == "auto" ? GridLength.Auto
        : s.EndsWith('*') ? new GridLength(s.Length == 1 ? 1 : double.Parse(s[..^1], System.Globalization.CultureInfo.InvariantCulture), GridUnitType.Star)
        : new GridLength(double.Parse(s, System.Globalization.CultureInfo.InvariantCulture));

    /// <summary>Вложенные элементы. Проверка типа через <c>is</c> под NativeAOT не всегда срабатывает.</summary>
    public static IEnumerable<FrameworkElement> Kids(Panel panel) => panel.Children.Select(c => c.As<FrameworkElement>());

    /// <summary>Где элемент стоял. Без этой памяти прежнее место может исчезнуть раньше, чем элемент из него вынут:
    /// WinUI тогда отвечает, что родителя нет, но и в новое место элемент не пускает.</summary>
    private static readonly ConditionalWeakTable<UIElement, Panel> Homes = [];

    /// <summary>Переставляет элемент в конец другого места.</summary>
    public static void Move(UIElement item, Panel to)
    {
        if (Homes.TryGetValue(item, out var old))
        {
            old.Children.Remove(item);
        }

        Homes.AddOrUpdate(item, to);
        to.Children.Add(item);
    }

    public static T With<T>(this T item, Action<T> change)
    {
        change(item);
        return item;
    }

    public static T Named<T>(this T item, string name, bool tip = false) where T : FrameworkElement
    {
        AutomationProperties.SetName(item, name);
        if (tip)
        {
            ToolTipService.SetToolTip(item, name);
        }

        return item;
    }

    /// <summary>Обычная кнопка: текст и, если нужен, значок.</summary>
    public static Button Push(string text, Action act, string? glyph = null, string look = "")
    {
        var color = look switch { "accent" => "onaccent", "stop" => "onrec", "danger" => "critical", _ => "text" };
        var label = new TextBlock { Text = text, TextTrimming = TextTrimming.CharacterEllipsis };
        var button = new Button { Content = glyph is null ? label : Row(8, Icon(glyph, 14, color), label) };
        if (look == "accent" && Known("AccentButtonStyle") is { } accent)
        {
            button.Style = accent;
        }

        if (look == "stop")
        {
            foreach (var (key, brush) in new[] { ("ButtonBackground", "rec"), ("ButtonBackgroundPointerOver", "rec"), ("ButtonBackgroundPressed", "rec"), ("ButtonForeground", "onrec"), ("ButtonForegroundPointerOver", "onrec"), ("ButtonForegroundPressed", "onrec") })
            {
                button.Resources[key] = Paint.Of(brush);
            }
        }

        if (look is "stop" or "danger")
        {
            label.Foreground = Paint.Of(color);
        }

        button.Click += (_, _) => act();
        return button.Named(text);
    }

    /// <summary>Кнопка без рамки со значком.</summary>
    public static Button Tool(string glyph, string name, Action act, double side = 32, double size = 16)
    {
        var button = new Button { Style = Flat, Width = side, Height = side, Content = Icon(glyph, size) };
        button.Click += (_, _) => act();
        return button.Named(name, tip: true);
    }

    public static Button Plain(UIElement content, Action act)
    {
        var button = new Button { Style = Flat, Content = content };
        button.Click += (_, _) => act();
        return content is TextBlock words ? button.Named(words.Text) : button;
    }

    public static Border Box(UIElement? child, double padding = 0) => new()
    {
        Child = child,
        Background = Paint.Of("card"),
        BorderBrush = Paint.Of("stroke"),
        BorderThickness = new Thickness(1),
        CornerRadius = new CornerRadius(4),
        Padding = new Thickness(padding),
    };

    /// <summary>Полоса с сообщением. <paramref name="look"/>: info, ok, warn, err, wait.</summary>
    public static Border Bar(string look, string? strong, string text, params UIElement?[] acts)
    {
        var (glyph, color, back) = look switch
        {
            "ok" => (Glyph.Ok, "success", "successbg"),
            "warn" => (Glyph.Warn, "caution", "cautionbg"),
            "err" => (Glyph.Error, "critical", "criticalbg"),
            _ => (Glyph.Info, "accent", "info"),
        };
        var words = Text("");
        if (strong is not null)
        {
            words.Inlines.Add(new Run { Text = $"{strong}. ", FontWeight = FontWeights.SemiBold });
        }

        words.Inlines.Add(new Run { Text = text });
        words.VerticalAlignment = VerticalAlignment.Center;
        FrameworkElement icon = look == "wait" ? Ring() : Icon(glyph, 16, color);
        icon.VerticalAlignment = VerticalAlignment.Top;
        icon.Margin = new Thickness(0, 2, 0, 0);
        var body = Columns(12, "16 * auto", icon, words);
        if (acts.Any(a => a is not null))
        {
            var flow = Flow(acts);
            body.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            body.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            body.Children.Add(flow);
            // в широком месте кнопки стоят справа, в узком уходят под текст
            body.SizeChanged += (_, e) =>
            {
                var wide = e.NewSize.Width >= 600;
                Grid.SetRow(flow, wide ? 0 : 1);
                Grid.SetColumn(flow, wide ? 2 : 1);
                Grid.SetColumnSpan(flow, wide ? 1 : 2);
                flow.Margin = new Thickness(0, wide ? 0 : 6, 0, 0);
                icon.Margin = new Thickness(0, wide ? 8 : 2, 0, 0);
            };
        }

        return new Border
        {
            Child = body,
            Background = Paint.Of(back),
            BorderBrush = Paint.Of("stroke"),
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(4),
            Padding = new Thickness(15, 10, 12, 11),
        };
    }

    /// <summary>Кнопки в ряд, лишние уходят на следующую строку.</summary>
    public static Panel Flow(params UIElement?[] items)
    {
        var flow = new Flow();
        foreach (var item in items)
        {
            if (item is not null)
            {
                flow.Children.Add(item);
            }
        }

        return flow;
    }

    public static ProgressRing Ring(double side = 16) => new() { Width = side, Height = side, MinWidth = side, MinHeight = side, IsActive = true };

    public static ProgressBar Progress(double part) => new() { Value = part * 100, Maximum = 100, HorizontalAlignment = HorizontalAlignment.Stretch };

    public static StackPanel Empty(string glyph, string? title, string text, params UIElement?[] acts)
    {
        var icon = Icon(glyph, 40, "text3");
        icon.Margin = new Thickness(0, 0, 0, 8);
        TextBlock Words(TextBlock t) => t.With(w => (w.TextAlignment, w.MaxWidth) = (TextAlignment.Center, 380));
        var panel = Column(8, icon, title is null ? null : Words(Text(title, 20, bold: true)), Words(Text(text, color: "text2")));
        if (acts.Length > 0)
        {
            panel.Children.Add(Row(8, acts).With(r => r.Margin = new Thickness(0, 8, 0, 0)));
        }

        foreach (var item in Kids(panel))
        {
            item.HorizontalAlignment = HorizontalAlignment.Center;
        }

        panel.VerticalAlignment = VerticalAlignment.Center;
        panel.HorizontalAlignment = HorizontalAlignment.Center;
        panel.Padding = new Thickness(24, 32, 24, 32);
        return panel;
    }

    /// <summary>Масштаб экрана, на котором значки показывали в последний раз.</summary>
    private static double iconScale = 1;

    /// <summary>Значок программы точка в точку под масштаб экрана, а до его загрузки — первая буква имени.</summary>
    public static FrameworkElement AppIcon(string? exe, double side = 20, string? path = null)
    {
        var name = Hub.AppName(exe);
        var letter = exe is null ? (UIElement)Icon(Glyph.Mic, side * .55, "onaccent") : new TextBlock
        {
            Text = name[..1], FontSize = side * .55, Foreground = Paint.Of("onaccent"), FontWeight = FontWeights.SemiBold,
            HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center,
        };
        var box = new Border { Width = side, Height = side, CornerRadius = new CornerRadius(side / 4), Background = Paint.Of("accent"), Child = letter };
        path ??= exe is null ? null : Hub.AppPath(exe);
        var wanted = 0;
        void Show()
        {
            var dots = (int)Math.Round(side * iconScale);
            if (dots == wanted)
            {
                return;
            }

            wanted = dots;
            Hub.Icon(path, dots, icon =>
            {
                if (dots == wanted)
                {
                    box.Child = new Image { Source = icon, Width = side, Height = side };
                    box.Background = null;
                }
            });
        }

        XamlRoot? screen = null;
        void Fit(XamlRoot root, XamlRootChangedEventArgs? _)
        {
            iconScale = root.RasterizationScale;
            Show();
        }

        void Leave()
        {
            if (screen is not null)
            {
                screen.Changed -= Fit;
                screen = null;
            }
        }

        Show();
        box.Loaded += (_, _) =>
        {
            Leave();
            if (box.XamlRoot is { } root)
            {
                screen = root;
                root.Changed += Fit;
                Fit(root, null);
            }
        };
        box.Unloaded += (_, _) => Leave();
        ToolTipService.SetToolTip(box, name);
        return box;
    }

    /// <summary>Знак Reco, «Диск». Те же фигуры, что в crates/reco/src/icon.rs: мелко волной идут сами полоски, крупно волна — просвет.</summary>
    public static Viewbox Sign(string state, double side)
    {
        var canvas = new Canvas { Width = side, Height = side };
        void Put(FrameworkElement shape, double x, double y)
        {
            Canvas.SetLeft(shape, x);
            Canvas.SetTop(shape, y);
            canvas.Children.Add(shape);
        }

        var rec = state == "rec";
        if (rec)
        {
            Put(new Ellipse { Width = side, Height = side, Fill = new SolidColorBrush(ColorHelper.FromArgb(255, 0xe0, 0x37, 0x2b)) }, 0, 0);
        }

        var ink = rec ? new SolidColorBrush(Colors.White) : Paint.Of("text");
        var s = rec ? Whole(side * .56) : side - (2 * Whole(side * .06));
        s -= (side - s) % 2;
        var at = (side - s) / 2;
        void Bar(double x, double y, double w, double h, double solid) =>
            Put(new Rectangle { Width = w, Height = h, RadiusX = Math.Min(w, h) / 2, RadiusY = Math.Min(w, h) / 2, Fill = ink, Opacity = solid }, at + x, at + y);
        double Wave(int i, int n) => Math.Sin((i + .5) / n * Math.PI * 2);
        if (s < 40)
        {
            double[] highs = s < 14 ? [.5, 1, .67] : [.5, .8, .56, .8, .5];
            var n = highs.Length;
            var gap = Math.Max(1, Whole(s * .07));
            var wide = Math.Floor((s - (gap * (n - 1))) / n);
            var from = Math.Floor((s - (wide * n) - (gap * (n - 1))) / 2);
            for (var i = 0; i < n; i++)
            {
                var high = Whole(highs[i] * s);
                Bar(from + (i * (wide + gap)), Whole(((s - high) / 2) - (n == 3 ? 0 : Wave(i, n) * s * .1)), wide, high, 1);
            }
        }
        else
        {
            const int n = 7;
            double gap = s * .045, wide = (s - (gap * (n - 1))) / n, r = s / 2, cut = s * .055;
            for (var i = 0; i < n; i++)
            {
                var x = i * (wide + gap);
                var half = Math.Sqrt(Math.Max(0, (r * r) - Math.Pow((x + (wide / 2) - r) * .93, 2)));
                var edge = r - (Wave(i, n) * s * .22) - (cut / 2);
                Bar(x, r - half, wide, edge - r + half, 1);
                Bar(x, edge + cut, wide, r + half - edge - cut, rec ? .75 : .5);
            }
        }

        return new Viewbox { Width = side, Height = side, Child = canvas };

        static double Whole(double v) => Math.Round(v, MidpointRounding.AwayFromZero);
    }

    public static ComboBox Pick(string name, IEnumerable<(string Id, string Text)> options, string? now, Action<string> act)
    {
        var box = new ComboBox { MinWidth = 0 };
        var ids = new List<string>();
        foreach (var (id, text) in options)
        {
            ids.Add(id);
            box.Items.Add(text);
        }

        box.SelectedIndex = Math.Max(0, ids.IndexOf(now ?? ""));
        box.SelectionChanged += (_, _) =>
        {
            if (box.SelectedIndex >= 0)
            {
                act(ids[box.SelectedIndex]);
            }
        };
        return box.Named(name);
    }

    public static ToggleSwitch Switch(string name, bool on, Action<bool> act)
    {
        var toggle = new ToggleSwitch { IsOn = on, OnContent = null, OffContent = null, MinWidth = 0 };
        toggle.Toggled += (_, _) => act(toggle.IsOn);
        return toggle.Named(name);
    }

    /// <summary>Пункт меню. <paramref name="hint"/> — серая подсказка справа.</summary>
    public static MenuFlyoutItem Item(string text, string? glyph, Action act, string? hint = null)
    {
        var item = new MenuFlyoutItem { Text = text };
        if (hint is not null)
        {
            item.KeyboardAcceleratorTextOverride = hint;
        }

        if (glyph is not null)
        {
            item.Icon = Icon(glyph);
        }

        item.Click += (_, _) => act();
        return item;
    }
}

/// <summary>Ряд с переносом.</summary>
public sealed partial class Flow : Panel
{
    public double Gap { get; set; } = 8;

    protected override Windows.Foundation.Size MeasureOverride(Windows.Foundation.Size room) => Place(room.Width, arrange: false);

    protected override Windows.Foundation.Size ArrangeOverride(Windows.Foundation.Size size)
    {
        Place(size.Width, arrange: true);
        return size;
    }

    private Windows.Foundation.Size Place(double width, bool arrange)
    {
        double x = 0, y = 0, line = 0, most = 0;
        foreach (var child in Children)
        {
            if (!arrange)
            {
                child.Measure(new Windows.Foundation.Size(width, double.PositiveInfinity));
            }

            var want = child.DesiredSize;
            if (x > 0 && x + want.Width > width + .5)
            {
                (x, y, line) = (0, y + line + Gap, 0);
            }

            if (arrange)
            {
                child.Arrange(new Windows.Foundation.Rect(x, y, Math.Min(want.Width, width), want.Height));
            }

            (x, line) = (x + want.Width + Gap, Math.Max(line, want.Height));
            most = Math.Max(most, x - Gap);
        }

        return new Windows.Foundation.Size(double.IsInfinity(width) ? most : Math.Min(most, width), y + line);
    }
}

/// <summary>
/// Часы одного экрана. Windows держит обработчик таймера, обработчик — экран, а экран — таймер, и уборка памяти этот круг
/// не разрывает. Поэтому экран, уходя, зовёт <see cref="Drop"/>: иначе он остаётся в памяти целиком.
/// </summary>
public sealed class Beat
{
    private readonly DispatcherQueueTimer timer = DispatcherQueue.GetForCurrentThread().CreateTimer();
    private readonly Windows.Foundation.TypedEventHandler<DispatcherQueueTimer, object> tick;

    public Beat(int ms, Action act, bool once = false)
    {
        (timer.Interval, timer.IsRepeating) = (TimeSpan.FromMilliseconds(ms), !once);
        tick = (_, _) => act();
        timer.Tick += tick;
    }

    public void Start() => timer.Start();

    public void Stop() => timer.Stop();

    public void Drop()
    {
        timer.Stop();
        timer.Tick -= tick;
    }
}

/// <summary>Строки длинного списка: строятся, только когда видны.</summary>
public sealed partial class Rows(Func<object, UIElement> build) : IElementFactory
{
    private Func<object, UIElement>? make = build;
    private readonly List<Border> all = [];
    private readonly Stack<Border> spare = new();

    public UIElement GetElement(ElementFactoryGetArgs args)
    {
        if (!spare.TryPop(out var holder))
        {
            all.Add(holder = new Border());
        }

        holder.Child = make?.Invoke(args.Data);
        return holder;
    }

    public void RecycleElement(ElementFactoryRecycleArgs args)
    {
        if (all.Find(b => ReferenceEquals(b, args.Element) || b.Equals(args.Element)) is { } holder)
        {
            holder.Child = null;
            spare.Push(holder);
        }
    }

    /// <summary>Экран уходит. Список Windows держит эти строки, а строки держали бы экран.</summary>
    public void Drop()
    {
        make = null;
        all.ForEach(b => b.Child = null);
        all.Clear();
        spare.Clear();
    }
}
