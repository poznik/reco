using System.Runtime.InteropServices;
using System.Runtime.InteropServices.WindowsRuntime;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Automation.Provider;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics.Imaging;

namespace Reco.App;

/// <summary>
/// Проверка окна без человека: выполняет шаги из файла и записывает, что видно на экране.
/// Запускает tools/check_ui.py ключом <c>--script</c>.
/// </summary>
/// <remarks>Нажимает настоящие кнопки по их именам, поэтому заодно проверяет, что у всех есть имена.</remarks>
public sealed class Rehearsal(string script)
{
    private readonly JsonArray log = [];

    /// <summary>Идёт проверка: окно не показывается, буфер обмена и «Загрузки» человека не трогаются.</summary>
    public static bool On => Program.First.Script is not null;

    public async void Run()
    {
        var steps = JsonNode.Parse(File.ReadAllText(script)).Items().ToList();
        for (var i = 0; i < 100 && Root?.XamlRoot is null; i++)
        {
            await Task.Delay(50);
        }

        foreach (var step in steps)
        {
            var note = new JsonObject { ["step"] = step.DeepClone() };
            log.Add((JsonNode)note);
            try
            {
                await Do(step, note);
            }
            catch (Exception e)
            {
                note["error"] = $"{e.GetType().Name}: {e.Message} {e.StackTrace?.Split('\n').FirstOrDefault(l => l.Contains("Reco.App"))?.Trim()}";
            }

            // всего и своих данных, остальное — разметка и WinUI
            note["mb"] = new JsonArray((int)(Environment.WorkingSet >> 20), (int)(GC.GetTotalMemory(false) >> 20));
            if (note.ContainsKey("error"))
            {
                // дальше шаги опираются на этот
                break;
            }
        }

        using (var file = File.Create(script + ".part"))
        using (var writer = new Utf8JsonWriter(file, new JsonWriterOptions { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping, Indented = true }))
        {
            log.WriteTo(writer);
        }

        File.Move(script + ".part", script + ".done", true);
        // закрываемся как у человека: заодно проверяется и выход
        App.One.Naming?.Hide();
        App.One.Tray?.Hide();
        if (App.One.Main is { } main)
        {
            main.Close();
        }
        else
        {
            App.One.Leave();
        }
    }

    /// <summary>То, что сейчас на экране. Между панелью и окном бывает миг, когда нет ничего.</summary>
    private static FrameworkElement? Root => App.One.Naming is { Open: true } card ? card.Root : App.One.Tray is { Open: true } panel ? panel.Root : App.One.Main?.Content?.As<FrameworkElement>();

    private async Task Do(JsonNode step, JsonObject note)
    {
        if (step["wander"] is JsonNode walk)
        {
            await Wander(walk, note);
        }

        if (step.Str("open") is { } wish)
        {
            App.One.Obey(Wish.Read(["--home", Hub.Home, .. wish.Split(' ')]));
            await Task.Delay(200);
        }

        if (step.Str("theme") is { } theme)
        {
            Root!.RequestedTheme = theme == "dark" ? ElementTheme.Dark : ElementTheme.Light;
        }

        if (step["size"] is JsonArray size)
        {
            var scale = Root!.XamlRoot.RasterizationScale;
            App.One.Main!.AppWindow.ResizeClient(new((int)(Json.Of(size[0]) * scale), (int)(Json.Of(size[1]) * scale)));
        }

        if (step["search"] is JsonValue words)
        {
            App.One.Main!.Records.Type(words.ToString());
        }

        if (step.Str("press") is { } name)
        {
            Press(Seek(Everything(), name, (int)step.Num("at")) ?? throw new InvalidOperationException($"нет кнопки «{name}»"));
        }

        if (step.Str("context") is { } words_)
        {
            var place = Everything().FirstOrDefault(e => Kind(e) == AutomationControlType.Text && Name(e).Contains(words_)) ?? throw new InvalidOperationException($"нет текста «{words_}»");
            FrameworkElementAutomationPeer.CreatePeerForElement(place).ShowContextMenu();
        }

        if (step["pick"] is JsonArray pick)
        {
            var box = Seek(Everything(), pick[0]!.ToString(), 0)?.As<ComboBox>() ?? throw new InvalidOperationException($"нет списка «{pick[0]}»");
            box.SelectedItem = box.Items.First(i => i.ToString()!.StartsWith(pick[1]!.ToString(), StringComparison.Ordinal));
        }

        if (step["fill"] is JsonArray fill)
        {
            Fill(fill[0]!.ToString(), fill[1]!.ToString());
        }

        if (step.Str("focus") is { } to)
        {
            await Microsoft.UI.Xaml.Input.FocusManager.TryFocusAsync(Seek(Everything(), to, 0) ?? throw new InvalidOperationException($"нет кнопки «{to}»"), FocusState.Programmatic);
        }

        if (step.Has("wait"))
        {
            await Task.Delay((int)step.Num("wait"));
        }

        if (step.Str("until") is { } text)
        {
            for (var i = 0; i < 100 && !Words().Any(w => w.Contains(text)); i++)
            {
                await Task.Delay(100);
            }

            if (!Words().Any(w => w.Contains(text)))
            {
                note["error"] = $"не появилось «{text}»";
            }
        }

        if (step.Str("gone") is { } old)
        {
            for (var i = 0; i < 100 && Words().Any(w => w.Contains(old)); i++)
            {
                await Task.Delay(100);
            }

            if (Words().Any(w => w.Contains(old)))
            {
                note["error"] = $"не исчезло «{old}»";
            }
        }

        if (step.Str("seen") is { } near)
        {
            // есть в разметке мало: текст должен попасть в окно без прокрутки
            bool Seen() => Everything().Any(e => Kind(e) == AutomationControlType.Text && Name(e).Contains(near)
                && e.TransformToVisual(Root).TransformPoint(default).Y is var y && y >= 0 && y < Root!.ActualHeight - 40);
            for (var i = 0; i < 30 && !Seen(); i++)
            {
                await Task.Delay(100);
            }

            if (!Seen())
            {
                note["error"] = $"за краем окна «{near}»";
            }
        }

        if (step.Is("read"))
        {
            note["text"] = new JsonArray([.. Words().Select(w => (JsonNode)w)]);
        }

        if (step.Is("collect"))
        {
            // что останется после уборки, то и есть утечка
            for (var i = 0; i < 3; i++)
            {
                GC.Collect();
                GC.WaitForPendingFinalizers();
                await Task.Delay(300);
            }
        }

        if (step.Is("cut"))
        {
            note["cut"] = new JsonArray([.. Cut().Select(w => (JsonNode)w)]);
        }

        if (step.Str("shot") is { } path)
        {
            await Task.Delay(120);
            await Shot(path);
        }
    }

    // ---------- случайные нажатия ----------

    /// <summary>
    /// Нажимает что попало из того, что на экране, и вводит что попало в поля. Один <c>seed</c> — одна дорога, пока экран тот же.
    /// </summary>
    /// <remarks>
    /// Каждое действие сразу уходит в файл рядом со сценарием: если окно упадёт, последняя строка назовёт виновника.
    /// <c>skip</c> — части имён, которые нажимать нельзя: скачать модели, включить автозапуск, сохранить ключ.
    /// Время между действиями измеряет, сколько окно не отвечало.
    /// </remarks>
    private async Task Wander(JsonNode walk, JsonObject note)
    {
        var random = new Random((int)walk.Num("seed"));
        var skip = walk["skip"].Items().Select(n => n.ToString()).ToList();
        var words = walk["words"].Items().Select(n => n.ToString()).ToList();
        var end = DateTime.Now.AddSeconds(walk.Num("seconds"));
        var tried = new Dictionary<string, int>();
        var (count, worst) = (0, 0.0);
        using var trail = new StreamWriter(script + ".trail", false) { AutoFlush = true };
        while (DateTime.Now < end)
        {
            if (Root?.XamlRoot is null)
            {
                await Task.Delay(50);
                continue;
            }

            var can = new List<(string What, string Name, UIElement At)>();
            foreach (var e in Everything(reach: true))
            {
                if (Choice(e) is { } choice && !skip.Any(choice.Name.Contains))
                {
                    can.Add((choice.What, choice.Name, e));
                }
            }

            if (can.Count == 0)
            {
                await Task.Delay(50);
                continue;
            }

            // редкое чаще: иначе всё время уходит на строки списка
            var least = can.Min(c => tried.GetValueOrDefault(c.Name));
            var rare = can.Where(c => tried.GetValueOrDefault(c.Name) <= least + 1).ToList();
            var from = random.Next(4) == 0 ? can : rare;
            var (what, name, at) = from[random.Next(from.Count)];
            tried[name] = tried.GetValueOrDefault(name) + 1;
            var began = System.Diagnostics.Stopwatch.StartNew();
            trail.Write($"{DateTime.Now:HH:mm:ss.fff} {what} «{name}»");
            try
            {
                Act(what, at, random, words);
            }
            catch (Exception e) when (e is InvalidOperationException or COMException or ArgumentException)
            {
                // пока выбирали, кнопка исчезла или выключилась: человек бы промахнулся
                trail.Write($" мимо: {e.GetType().Name}");
            }

            // очередь окна пуста, когда до неё дошло самое неважное
            var free = new TaskCompletionSource();
            at.DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, free.SetResult);
            await free.Task;
            var ms = began.Elapsed.TotalMilliseconds;
            trail.WriteLine($" {Environment.WorkingSet >> 20} МБ {ms:0} мс");
            worst = Math.Max(worst, ms);
            count++;
            // половина нажатий подряд, не дожидаясь ответа на прошлое
            await Task.Delay(random.Next(2) == 0 ? random.Next(20) : random.Next(60, 500));
        }

        note["count"] = count;
        note["names"] = tried.Count;
        note["worst_ms"] = (int)worst;
    }

    private static (string What, string Name)? Choice(UIElement e)
    {
        try
        {
            var name = Name(e);
            return Kind(e) switch
            {
                AutomationControlType.Button or AutomationControlType.MenuItem or AutomationControlType.CheckBox or AutomationControlType.RadioButton
                    when name.Length > 0 && FrameworkElementAutomationPeer.CreatePeerForElement(e).IsEnabled() => ("нажать", name),
                AutomationControlType.ComboBox when As<ComboBox>(e) is { IsEnabled: true, Items.Count: > 0 } => ("выбрать", name),
                AutomationControlType.Edit when As<TextBox>(e) is { IsEnabled: true, IsReadOnly: false } => ("ввести", name),
                AutomationControlType.Text when name.Length > 20 => ("меню", name),
                _ => null,
            };
        }
        catch (Exception)
        {
            // у служебных частей шаблонов имён нет
            return null;
        }
    }

    private static void Act(string what, UIElement at, Random random, List<string> words)
    {
        switch (what)
        {
            case "нажать":
                Press(at);
                break;
            case "выбрать":
                var box = at.As<ComboBox>();
                box.SelectedIndex = random.Next(box.Items.Count);
                break;
            case "ввести":
                at.Focus(FocusState.Programmatic);
                at.As<TextBox>().Text = words[random.Next(words.Count)];
                break;
            case "меню":
                FrameworkElementAutomationPeer.CreatePeerForElement(at).ShowContextMenu();
                break;
        }
    }

    // ---------- что на экране ----------

    /// <summary>Тексты, которым не хватило места: с многоточием, срезаны рамкой или уходят за край окна.</summary>
    private static IEnumerable<string> Cut()
    {
        foreach (var e in Everything())
        {
            if (As<TextBlock>(e) is not { Text.Length: > 0, ActualWidth: > 0 } text)
            {
                continue;
            }

            var at = text.TransformToVisual(Root).TransformPoint(default);
            var slot = Microsoft.UI.Xaml.Controls.Primitives.LayoutInformation.GetLayoutSlot(text);
            var why = text.IsTextTrimmed ? "многоточие" : at.X < -1 || at.X + text.ActualWidth > Root!.ActualWidth + 1 ? "край окна"
                : text.DesiredSize.Width > slot.Width + 1 || text.DesiredSize.Height > slot.Height + 1 ? "рамка" : null;
            if (why is not null)
            {
                yield return $"{why}: {text.Text}";
            }
        }
    }

    /// <summary>Что показано. С <paramref name="reach"/> — только то, до чего дотянется мышь: под диалогом ничего не нажать.</summary>
    private static IEnumerable<UIElement> Everything(bool reach = false)
    {
        var all = new List<UIElement>();
        void Walk(DependencyObject at)
        {
            for (var i = 0; i < VisualTreeHelper.GetChildrenCount(at); i++)
            {
                var child = VisualTreeHelper.GetChild(at, i).As<UIElement>();
                if (child.Visibility == Visibility.Visible)
                {
                    all.Add(child);
                    Walk(child);
                }
            }
        }

        if (Root is not { XamlRoot: { } screen } root)
        {
            return all;
        }

        var popups = VisualTreeHelper.GetOpenPopupsForXamlRoot(screen).ToList();
        var dialog = reach ? popups.FindIndex(p => p.Child is { } c && As<ContentDialog>(c) is not null) : -1;
        if (dialog < 0)
        {
            Walk(root);
        }

        // верхние в этом списке первые
        foreach (var popup in dialog < 0 ? popups : popups.Take(dialog + 1))
        {
            if (popup.Child is { } child)
            {
                all.Add(child);
                Walk(child);
            }
        }

        return all;
    }

    private static AutomationControlType Kind(UIElement e) => FrameworkElementAutomationPeer.CreatePeerForElement(e)?.GetAutomationControlType() ?? AutomationControlType.Custom;

    private static string Name(UIElement e) => FrameworkElementAutomationPeer.CreatePeerForElement(e)?.GetName() ?? "";

    private static List<string> Words()
    {
        var words = new List<string>();
        foreach (var e in Everything())
        {
            try
            {
                if (Kind(e) == AutomationControlType.Text && Name(e) is { Length: > 0 } name)
                {
                    words.Add(name);
                }
                else if (Kind(e) == AutomationControlType.Edit)
                {
                    words.Add($"[{e.As<TextBox>().Text}]");
                }
            }
            catch (Exception)
            {
                // у служебных частей шаблонов имён нет
            }
        }

        return words;
    }

    private static UIElement? Seek(IEnumerable<UIElement> all, string name, int at)
    {
        var fit = all.Where(e => Kind(e) is AutomationControlType.Button or AutomationControlType.MenuItem or AutomationControlType.CheckBox or AutomationControlType.RadioButton or AutomationControlType.ComboBox or AutomationControlType.ListItem && (Name(e) == name || (name.EndsWith('*') && Name(e).StartsWith(name[..^1], StringComparison.Ordinal)))).ToList();
        return fit.ElementAtOrDefault(at < 0 ? fit.Count + at : at);
    }

    private static void Press(UIElement e)
    {
        var peer = FrameworkElementAutomationPeer.CreatePeerForElement(e);
        if (!peer.IsEnabled())
        {
            throw new InvalidOperationException("кнопка выключена");
        }

        if (peer.GetPattern(PatternInterface.Invoke) is { } invoke)
        {
            invoke.As<IInvokeProvider>().Invoke();
        }
        else if (peer.GetPattern(PatternInterface.Toggle) is { } toggle)
        {
            toggle.As<IToggleProvider>().Toggle();
        }
        else if (peer.GetPattern(PatternInterface.SelectionItem) is { } select)
        {
            select.As<ISelectionItemProvider>().Select();
        }
        else
        {
            peer.GetPattern(PatternInterface.ExpandCollapse).As<IExpandCollapseProvider>().Expand();
        }
    }

    private static void Fill(string name, string text)
    {
        var fit = Everything().Reverse().Where(e => Name(e).Contains(name)).ToList();
        // у поля с числом внутри есть обычное поле с тем же именем, поэтому сначала ищем числовое
        if (fit.Select(As<NumberBox>).FirstOrDefault(b => b is not null) is { } number)
        {
            number.Value = double.Parse(text);
        }
        else if (fit.Select(As<TextBox>).FirstOrDefault(b => b is not null) is { } box)
        {
            box.Focus(FocusState.Programmatic);
            box.Text = text;
        }
        else
        {
            throw new InvalidOperationException($"нет поля «{name}»");
        }
    }

    private static T? As<T>(UIElement e) where T : class
    {
        try
        {
            return e.As<T>();
        }
        catch (InvalidCastException)
        {
            return null;
        }
    }

    private static async Task Shot(string path)
    {
        var root = Root!;
        var back = Paint.Color("mica");
        var pages = new List<(UIElement What, double X, double Y)> { (root, 0, 0) };
        foreach (var popup in VisualTreeHelper.GetOpenPopupsForXamlRoot(root.XamlRoot).Reverse())
        {
            if (popup.Child is { } child && child.As<FrameworkElement>() is { ActualWidth: > 0, ActualHeight: > 0 } own)
            {
                var at = own.TransformToVisual(null).TransformPoint(default);
                // окно проверки стоит за краем экрана, а меню Windows не выпускает с экрана: на снимке оно в углу
                var away = at.X < 0 || at.Y < 0 || at.X > root.ActualWidth || at.Y > root.ActualHeight;
                pages.Add((own, away ? root.ActualWidth - own.ActualWidth - 20 : at.X, away ? 100 : at.Y));
            }
        }

        byte[]? canvas = null;
        var (w, h, scale) = (0, 0, root.XamlRoot.RasterizationScale);
        foreach (var (what, x, y) in pages)
        {
            var picture = new RenderTargetBitmap();
            await picture.RenderAsync(what);
            // обёртку всплывающей карточки Windows рисует пустой, а то, что внутри неё, — как надо
            for (var one = what; picture.PixelWidth == 0 && VisualTreeHelper.GetChildrenCount(one) > 0;)
            {
                one = VisualTreeHelper.GetChild(one, 0).As<UIElement>();
                await picture.RenderAsync(one);
            }

            var pixels = (await picture.GetPixelsAsync()).ToArray();
            if (canvas is null)
            {
                (w, h) = (picture.PixelWidth, picture.PixelHeight);
                canvas = new byte[w * h * 4];
                for (var i = 0; i < canvas.Length; i += 4)
                {
                    (canvas[i], canvas[i + 1], canvas[i + 2], canvas[i + 3]) = (back.B, back.G, back.R, 255);
                }
            }

            var (left, top) = ((int)(x * scale), (int)(y * scale));
            for (var row = 0; row < picture.PixelHeight; row++)
            {
                for (var col = 0; col < picture.PixelWidth; col++)
                {
                    var (tx, ty) = (left + col, top + row);
                    if (tx < 0 || ty < 0 || tx >= w || ty >= h)
                    {
                        continue;
                    }

                    var (from, to) = ((row * picture.PixelWidth + col) * 4, (ty * w + tx) * 4);
                    var rest = 255 - pixels[from + 3];
                    for (var c = 0; c < 3; c++)
                    {
                        canvas[to + c] = (byte)Math.Min(255, pixels[from + c] + canvas[to + c] * rest / 255);
                    }
                }
            }
        }

        using var stream = File.Create(path).AsRandomAccessStream();
        var encoder = await BitmapEncoder.CreateAsync(BitmapEncoder.PngEncoderId, stream);
        encoder.SetPixelData(BitmapPixelFormat.Bgra8, BitmapAlphaMode.Ignore, (uint)w, (uint)h, 96, 96, canvas!);
        await encoder.FlushAsync();
    }
}
