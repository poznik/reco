using System.Runtime.InteropServices;
using System.Text.Json.Nodes;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Input;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;
using Windows.Graphics;
using Windows.UI.Core;
using VirtualKey = Windows.System.VirtualKey;

namespace Reco.App;

/// <summary>Страница главного окна.</summary>
public interface IPage
{
    FrameworkElement View { get; }

    /// <summary>То, что стоит в середине заголовка.</summary>
    FrameworkElement? Middle => null;

    /// <summary>Подпись слева, если это не записи.</summary>
    string? Caption => null;

    /// <summary>Escape. Ответ — нашлось ли что закрыть.</summary>
    bool Escape() => false;

    bool Key(VirtualKey key, bool ctrl) => false;

    /// <summary>Страницу показали снова или в первый раз.</summary>
    void Enter() { }

    /// <summary>Вместо страницы показали другую.</summary>
    void Leave() { }

    /// <summary>Страница больше не нужна.</summary>
    void Close() => Leave();

    /// <summary>Сколько снизу занято управлением: сообщения встают выше.</summary>
    double Foot => 0;
}

/// <summary>Главное окно: заголовок, страница, сообщения внизу.</summary>
public sealed partial class Shell : Window
{
    private readonly Grid root = new() { Background = null };
    private readonly Grid bar = new() { Height = 48 };
    private readonly Grid body = new();
    private readonly StackPanel toasts = new() { VerticalAlignment = VerticalAlignment.Bottom, HorizontalAlignment = HorizontalAlignment.Center, Margin = new Thickness(16, 0, 16, 24) };
    private readonly DispatcherQueueTimer fade;
    /// <summary>Место кнопки обновления. Пусто, пока новой версии нет.</summary>
    private readonly Border update = new() { VerticalAlignment = VerticalAlignment.Center, Visibility = Visibility.Collapsed };
    private readonly List<Action> live = [];
    private string shape = "";
    private IPage page = null!;
    private Action? expired;
    private bool closed;

    public Records Records { get; private set; }

    public Shell()
    {
        Title = "Reco";
        SystemBackdrop = new MicaBackdrop();
        ExtendsContentIntoTitleBar = true;
        AppWindow.TitleBar.PreferredHeightOption = TitleBarHeightOption.Tall;
        AppWindow.SetIcon(System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "reco.ico"));
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition());
        Grid.SetRow(body, 1);
        Grid.SetRowSpan(toasts, 2);
        root.Children.Add(bar);
        root.Children.Add(body);
        root.Children.Add(toasts);
        root.KeyboardAcceleratorPlacementMode = KeyboardAcceleratorPlacementMode.Hidden;
        root.PreviewKeyDown += OnKey;
        root.Loaded += (_, _) => Paint.Follow(root.ActualTheme);
        root.ActualThemeChanged += (_, _) => Hub.Safely("тема", Repaint);
        bar.SizeChanged += (_, _) => Hub.Safely("заголовок", () =>
        {
            Offer();
            Spread();
            Cut();
        });
        Hub.Ticked += Offer;
        Content = root;
        SetTitleBar(bar);
        fade = DispatcherQueue.CreateTimer();
        fade.IsRepeating = false;
        fade.Interval = TimeSpan.FromSeconds(7);
        fade.Tick += (_, _) => Hub.Safely("сообщение", HideToast);
        Closed += (_, _) => Hub.Safely("закрытие", () =>
        {
            closed = true;
            Hub.Ticked -= Offer;
            HideToast();
            page.Close();
            Records?.Close();
        });
        Place();
        Paint.Follow(root.ActualTheme);
        Records = new Records(this);
        Show(Records);
    }

    // ---------- страницы ----------

    public void Show(IPage next)
    {
        if (!ReferenceEquals(page, next))
        {
            page?.Leave();
        }

        page = next;
        body.Children.Clear();
        body.Children.Add(next.View);
        next.Enter();
        Head();
    }

    public void ShowRecords() => Show(Records);

    public void ShowSettings(string? section = null) => Show(new SettingsPage(this, section));

    public void ShowSetup() => Show(new SetupPage(this));

    /// <summary>Что в полосе заголовка принимает нажатия само.</summary>
    private readonly List<FrameworkElement> touchable = [];

    public bool At(IPage one) => ReferenceEquals(page, one);

    private void Head()
    {
        bar.Children.Clear();
        touchable.Clear();
        Spread();
        // пустой фон ловит нажатия, за полосу окно и тянут
        bar.Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent);
        var left = Ui.Row(12);
        left.Margin = new Thickness(16, 0, 8, 0);
        if (page is SettingsPage)
        {
            left.Margin = new Thickness(6, 0, 8, 0);
            var back = Ui.Tool(Glyph.Back, "К записям", ShowRecords, 36);
            left.Children.Add(back);
            touchable.Add(back);
        }

        left.Children.Add(Ui.Sign("idle", 16));
        left.Children.Add(Ui.Text(page.Caption ?? "Reco", 12, wrap: false));
        foreach (var item in Ui.Kids(left))
        {
            item.VerticalAlignment = VerticalAlignment.Center;
        }

        bar.Children.Add(left);
        if (page.Middle is { } middle)
        {
            middle.VerticalAlignment = VerticalAlignment.Center;
            Grid.SetColumn(middle, 1);
            Ui.Move(middle, bar);
            touchable.Add(middle);
        }

        if (page is Records)
        {
            var gear = Ui.Tool(Glyph.Settings, "Настройки", () => ShowSettings(), 36);
            var right = Ui.Row(4);
            Ui.Move(update, right);
            right.Children.Add(gear);
            (right.HorizontalAlignment, right.VerticalAlignment, right.Margin) = (HorizontalAlignment.Right, VerticalAlignment.Center, new Thickness(8, 0, 148, 0));
            Grid.SetColumn(right, 2);
            bar.Children.Add(right);
            touchable.Add(update);
            touchable.Add(gear);
        }

        CutLater();
    }

    /// <summary>Кнопка «Обновить» появляется, меняется и исчезает вслед за состоянием.</summary>
    private void Offer()
    {
        // до первой раскладки ширина неизвестна
        var tight = bar.ActualWidth is > 0 and <= 760;
        var now = $"{Updates.Shape} {tight} {Paint.Dark}";
        if (now != shape)
        {
            shape = now;
            live.Clear();
            update.Fill(Updates.Button(() => Try(Updates.Install), live.Add, tight));
            Spread();
            CutLater();
        }

        foreach (var act in live)
        {
            act();
        }
    }

    /// <summary>Место кнопок известно только после раскладки.</summary>
    private void CutLater()
    {
        bar.LayoutUpdated += Once;
        void Once(object? _, object e)
        {
            bar.LayoutUpdated -= Once;
            Cut();
        }
    }

    /// <summary>Поиск стоит посередине окна, пока ему хватает места, а в узком окне занимает всё между краями.</summary>
    private void Spread()
    {
        var star = new GridLength(1, GridUnitType.Star);
        // с кнопкой обновления правый край шире, и поиск посередине уже не помещается
        var wide = bar.ActualWidth >= (update.Visibility == Visibility.Visible && page is Records ? 1140 : 900);
        while (bar.ColumnDefinitions.Count < 3)
        {
            bar.ColumnDefinitions.Add(new ColumnDefinition());
        }

        var (left, middle, right) = (bar.ColumnDefinitions[0], bar.ColumnDefinitions[1], bar.ColumnDefinitions[2]);
        left.Width = page.Middle is null || wide ? star : GridLength.Auto;
        middle.Width = page.Middle is null ? new GridLength(0) : wide ? new GridLength(4, GridUnitType.Star) : star;
        middle.MaxWidth = wide ? 520 : double.PositiveInfinity;
        right.Width = page.Middle is not null && wide ? star : GridLength.Auto;
    }

    /// <summary>Поля и кнопки внутри полосы заголовка окно должно отдать нам, иначе за них его тянут.</summary>
    private void Cut() => Hub.Safely("заголовок", () =>
    {
        if (closed || root.XamlRoot is null)
        {
            return;
        }

        var scale = root.XamlRoot.RasterizationScale;
        var cuts = new List<RectInt32>();
        var edge = AppWindow.ClientSize.Width - AppWindow.TitleBar.RightInset;
        void Add(FrameworkElement e)
        {
            if (e.Visibility == Visibility.Collapsed || e.ActualWidth == 0)
            {
                return;
            }

            var at = e.TransformToVisual(null).TransformPoint(default);
            var (x, right) = ((int)(at.X * scale), Math.Min(edge, (int)((at.X + e.ActualWidth) * scale)));
            if (right > x)
            {
                cuts.Add(new RectInt32(x, (int)(at.Y * scale), right - x, (int)(e.ActualHeight * scale)));
            }
        }

        foreach (var item in touchable)
        {
            Add(item);
        }

        InputNonClientPointerSource.GetForWindowId(AppWindow.Id).SetRegionRects(NonClientRegionKind.Passthrough, [.. cuts]);
    });

    private void Repaint()
    {
        Paint.Follow(root.ActualTheme);
        HideToast();
        var (id, at) = (Records.Id, page);
        Records.Close();
        Records = new Records(this, id);
        Offer();
        Show(at switch { SettingsPage s => new SettingsPage(this, s.Section).With(n => n.Meet(s.Person)), SetupPage => new SetupPage(this), _ => Records });
    }

    // ---------- клавиши ----------

    public static bool Held(VirtualKey key) => InputKeyboardSource.GetKeyStateForCurrentThread(key).HasFlag(CoreVirtualKeyStates.Down);

    private void OnKey(object sender, KeyRoutedEventArgs e)
    {
        var ctrl = Held(VirtualKey.Control);
        e.Handled = (e.Key == VirtualKey.Escape && page.Escape()) || page.Key(e.Key, ctrl);
    }

    // ---------- сообщения ----------

    /// <summary>Сообщение внизу окна. <paramref name="after"/> случится, если за семь секунд не нажали кнопку.</summary>
    public void Toast(string text, string? label = null, Action? act = null, Action? after = null)
    {
        if (closed)
        {
            // разметки уже нет, трогать её нельзя, а начатое надо закончить
            after?.Invoke();
            return;
        }

        HideToast();
        expired = after;
        var row = Ui.Row(12, Ui.Text(text).With(t => t.MaxWidth = 420));
        if (label is not null)
        {
            row.Children.Add(Ui.Push(label, () =>
            {
                expired = null;
                HideToast();
                act?.Invoke();
            }));
        }

        row.Children.Add(Ui.Tool(Glyph.X, "Закрыть", HideToast, 28, 12));
        foreach (var item in Ui.Kids(row))
        {
            item.VerticalAlignment = VerticalAlignment.Center;
        }

        toasts.Margin = new Thickness(16, 0, 16, 24 + page.Foot);
        toasts.Children.Add(new Border
        {
            Child = row, Background = Paint.Of("flyout"), BorderBrush = Paint.Of("strong"), BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(8), Padding = new Thickness(16, 10, 10, 10), Shadow = new ThemeShadow(), Translation = new System.Numerics.Vector3(0, 0, 32),
        });
        fade.Start();
    }

    private void HideToast()
    {
        fade.Stop();
        toasts.Children.Clear();
        var last = expired;
        expired = null;
        last?.Invoke();
    }

    /// <summary>Делает работу, о неудаче говорит внизу окна.</summary>
    public async void Try(Func<Task> work)
    {
        try
        {
            await work();
        }
        catch (RecoException e)
        {
            Toast(Say.Cap(e.Message));
        }
        catch (Exception e)
        {
            Hub.Fault("действие", e);
            Toast("Не получилось, подробности в журнале");
        }
    }

    // ---------- окна поверх ----------

    private readonly SemaphoreSlim turn = new(1, 1);
    private readonly HashSet<string> asking = [];

    /// <summary>Вопрос поверх окна. Двух сразу WinUI не показывает: такой же второй не нужен, другой ждёт очереди.</summary>
    public async Task<bool> Dialog(string title, UIElement content, string yes, string no = "Отмена", bool danger = false)
    {
        if (!asking.Add(title))
        {
            return false;
        }

        await turn.WaitAsync();
        try
        {
            return await Ask(title, content, yes, no, danger);
        }
        finally
        {
            turn.Release();
            asking.Remove(title);
        }
    }

    private async Task<bool> Ask(string title, UIElement content, string yes, string no, bool danger)
    {
        var dialog = new ContentDialog
        {
            XamlRoot = root.XamlRoot, Title = title, Content = content, PrimaryButtonText = yes, CloseButtonText = no,
            DefaultButton = danger ? ContentDialogButton.Close : ContentDialogButton.Primary, RequestedTheme = root.ActualTheme,
        };
        if (Ui.Known("DefaultContentDialogStyle") is { } style)
        {
            dialog.Style = style;
        }

        return await dialog.ShowAsync() == ContentDialogResult.Primary;
    }

    public static void Copy(string text)
    {
        if (Rehearsal.On)
        {
            File.WriteAllText(System.IO.Path.Combine(Hub.Home, "буфер.txt"), text);
            return;
        }

        var data = new DataPackage();
        data.SetText(text);
        Clipboard.SetContent(data);
        Clipboard.Flush();
    }

    public nint Handle => WinRT.Interop.WindowNative.GetWindowHandle(this);

    // ---------- место на экране ----------

    private static string PlaceFile => System.IO.Path.Combine(Hub.Home, "window.json");

    private void Place()
    {
        var scale = Native.GetDpiForWindow(Handle) / 96.0;
        var area = DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Primary).WorkArea;
        var (w, h) = ((int)Math.Min(1360 * scale, area.Width * .92), (int)Math.Min(860 * scale, area.Height * .92));
        var at = new RectInt32(area.X + (area.Width - w) / 2, area.Y + (area.Height - h) / 2, w, h);
        var full = false;
        try
        {
            if (File.Exists(PlaceFile) && JsonNode.Parse(File.ReadAllText(PlaceFile)) is { } saved)
            {
                var old = new RectInt32((int)saved.Num("x"), (int)saved.Num("y"), (int)saved.Num("w"), (int)saved.Num("h"));
                var there = DisplayArea.GetFromRect(old, DisplayAreaFallback.None);
                if (there is not null && old.Width > 300 && old.Height > 300)
                {
                    at = old;
                }

                full = saved.Is("full");
            }
        }
        catch (Exception e) when (e is IOException or System.Text.Json.JsonException or UnauthorizedAccessException)
        {
            Hub.Fault("место окна", e);
        }

        AppWindow.MoveAndResize(at);
        var kind = AppWindow.Presenter.As<OverlappedPresenter>();
        kind.PreferredMinimumWidth = (int)(480 * scale);
        kind.PreferredMinimumHeight = (int)(480 * scale);
        if (full)
        {
            kind.Maximize();
        }

        AppWindow.Closing += (_, _) => Hub.Safely("место окна", () =>
        {
            var max = kind.State == OverlappedPresenterState.Maximized;
            var (p, s) = (AppWindow.Position, AppWindow.Size);
            var now = max || kind.State == OverlappedPresenterState.Minimized ? at : new RectInt32(p.X, p.Y, s.Width, s.Height);
            File.WriteAllText(PlaceFile, new JsonObject { ["x"] = now.X, ["y"] = now.Y, ["w"] = now.Width, ["h"] = now.Height, ["full"] = max }.ToJsonString());
        });
    }

    public void Front()
    {
        if (AppWindow.Presenter.As<OverlappedPresenter>() is { State: OverlappedPresenterState.Minimized } kind)
        {
            kind.Restore();
        }

        if (Rehearsal.On)
        {
            // проверка не мешает человеку: окно живёт за краем экрана и фокус не забирает
            AppWindow.Move(new PointInt32(-20_000, 0));
            AppWindow.Show(false);
            return;
        }

        Activate();
        Native.SetForegroundWindow(Handle);
    }
}

public static partial class Native
{
    [LibraryImport("user32")]
    public static partial uint GetDpiForWindow(nint window);

    [LibraryImport("user32")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool SetForegroundWindow(nint window);

    [LibraryImport("user32")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool AllowSetForegroundWindow(int process);

    [LibraryImport("user32")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static unsafe partial bool GetClientRect(nint window, int* rect);

    /// <summary>Место внутри рамки окна, пиксели экрана.</summary>
    public static unsafe Windows.Graphics.SizeInt32 ClientSize(nint window)
    {
        // начало всегда в нуле, поэтому правый нижний угол и есть размер
        var edges = stackalloc int[4];
        return GetClientRect(window, edges) ? new(edges[2], edges[3]) : default;
    }

    /// <summary>Размер внутри рамки у окна без заголовка.</summary>
    public static void Fit(Window window, int w, int h)
    {
        window.AppWindow.ResizeClient(new(w, h));
        // Windows прибавляет и высоту заголовка, которого нет
        var real = ClientSize(WinRT.Interop.WindowNative.GetWindowHandle(window));
        if (real.Width != w || real.Height != h)
        {
            var size = window.AppWindow.Size;
            window.AppWindow.Resize(new(size.Width + w - real.Width, size.Height + h - real.Height));
        }
    }

    [LibraryImport("user32")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetWindowDisplayAffinity(nint window, uint kind);

    /// <summary>Окно видит только человек за этим ПК: на показе экрана его нет.</summary>
    public static void HideFromCapture(nint window) => SetWindowDisplayAffinity(window, 0x11);

    [LibraryImport("shell32")]
    private static partial int SHGetKnownFolderPath(in Guid folder, uint flags, nint user, out nint path);

    /// <summary>«Загрузки», где бы они ни лежали.</summary>
    public static string Downloads()
    {
        if (Rehearsal.On)
        {
            return Directory.CreateDirectory(Path.Combine(Hub.Home, "загрузки")).FullName;
        }

        var code = SHGetKnownFolderPath(new Guid("374DE290-123F-4565-9164-39C4925E467B"), 0, 0, out var at);
        try
        {
            return code == 0 && Marshal.PtrToStringUni(at) is { } path ? path : throw new RecoException("папка «Загрузки» не нашлась");
        }
        finally
        {
            Marshal.FreeCoTaskMem(at);
        }
    }
}

public static class Casts
{
    /// <summary>Под NativeAOT обычное приведение к типу WinUI срабатывает не всегда.</summary>
    public static T As<T>(this object o) => WinRT.CastExtensions.As<T>(o);
}
