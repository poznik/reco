using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Reco.App;

/// <summary>Первая настройка в четыре шага. Макет prototype/ui/setup.html.</summary>
public sealed class SetupPage : IPage
{
    private static readonly string[] Names = ["Программы", "Модель расшифровки", "Итоги", "Календари"];

    private readonly Shell shell;
    private readonly Grid view = new();
    private readonly StackPanel steps = new() { Spacing = 4, Padding = new Thickness(12, 20, 12, 20) };
    private readonly ScrollViewer scroll = new() { HorizontalScrollMode = ScrollMode.Disabled };
    private readonly Border foot = new() { BorderBrush = Paint.Of("divider"), BorderThickness = new Thickness(0, 1, 0, 0), Padding = new Thickness(36, 16, 36, 16) };
    private readonly HashSet<string> apps = new(StringComparer.OrdinalIgnoreCase);
    private readonly List<Action> live = [];
    private List<SettingsPage.Program_> known = [];
    private string model = "", via = "";
    private UIElement? said;
    private int turn;

    public int Step { get; private set; } = 1;

    public FrameworkElement View => view;

    public string Caption => "Reco: первая настройка";

    public SetupPage(Shell shell)
    {
        this.shell = shell;
        var page = new Border { Child = Ui.Rows("* auto", scroll, foot), Background = Paint.Of("layer"), BorderBrush = Paint.Of("stroke"), BorderThickness = new Thickness(1, 1, 0, 0), CornerRadius = new CornerRadius(8, 0, 0, 0) };
        Grid.SetColumn(page, 1);
        view.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(252) });
        view.ColumnDefinitions.Add(new ColumnDefinition());
        view.Children.Add(steps);
        view.Children.Add(page);
        view.SizeChanged += (_, _) => Hub.Safely("первая настройка", () =>
        {
            var narrow = view.ActualWidth < 760;
            steps.Visibility = narrow ? Visibility.Collapsed : Visibility.Visible;
            view.ColumnDefinitions[0].Width = new GridLength(narrow ? 0 : 252);
        });
        Hub.Ticked += Tick;
        Hub.Learned += Known;
        Known();
        Draw();
    }

    public void Leave()
    {
        Hub.Ticked -= Tick;
        Hub.Learned -= Known;
    }

    /// <summary>Настройки приходят не сразу: окно открывается раньше, чем ответит трей.</summary>
    private void Known()
    {
        if (model.Length > 0 || Hub.Settings is null)
        {
            return;
        }

        model = Hub.Settings.Str("model") ?? "";
        via = Hub.Settings["summary"].Str("via") ?? "";
        apps.UnionWith(Hub.Settings.List("apps").Select(a => a.ToString()));
        shell.Try(async () =>
        {
            known = await SettingsPage.Known(apps);
            Draw();
        });
    }

    private void Tick()
    {
        foreach (var act in live)
        {
            act();
        }
    }

    public void Go(int step)
    {
        (Step, said) = (step, null);
        Draw();
        scroll.ChangeView(null, 0, null, true);
    }

    private void Draw()
    {
        turn++;
        live.Clear();
        steps.Children.Clear();
        foreach (var (name, i) in Names.Select((n, i) => (n, i + 1)))
        {
            var (on, done) = (Step == i, Step > i);
            var sign = done ? (UIElement)Ui.Icon(Glyph.Check, 12, "success") : Ui.Text($"{i}", 12, on ? "onaccent" : "text2").With(t => t.HorizontalAlignment = HorizontalAlignment.Center).With(t => t.VerticalAlignment = VerticalAlignment.Center);
            var ring = new Border { Width = 24, Height = 24, CornerRadius = new CornerRadius(12), BorderThickness = new Thickness(1), BorderBrush = Paint.Of(done ? "success" : on ? "accent" : "strong"), Background = on ? Paint.Of("accent") : null, Child = sign };
            var button = Ui.Plain(Ui.Columns(12, "24 *", ring, Ui.Text(name, bold: on, color: on ? "text" : "text2", wrap: false).With(t => t.VerticalAlignment = VerticalAlignment.Center)), () => { if (done) Go(i); });
            (button.HorizontalAlignment, button.HorizontalContentAlignment, button.Height, button.Padding) = (HorizontalAlignment.Stretch, HorizontalAlignment.Stretch, 40, new Thickness(12, 0, 12, 0));
            button.IsTabStop = done;
            if (on)
            {
                button.Background = Paint.Of("selected");
            }

            steps.Children.Add(button.Named(name));
        }

        var body = Ui.Column(16);
        body.Padding = new Thickness(36, 28, 36, 28);
        switch (Step)
        {
            case 1: Apps(body); break;
            case 2: Models(body); break;
            case 3: Summary(body); break;
            case 4: Calendars(body); break;
            default: Ready(body); break;
        }

        scroll.Content = Step > 4 ? body : Ui.Page(body, 712);
        foot.Visibility = Step > 4 ? Visibility.Collapsed : Visibility.Visible;
        var row = Ui.Columns(8, "auto auto * auto auto", Step > 1 ? Ui.Push("Назад", () => Go(Step - 1)) : null,
            Ui.Text($"Шаг {Step} из 4", color: "text3", wrap: false).With(t => t.VerticalAlignment = VerticalAlignment.Center), null,
            Step > 2 ? Ui.Push("Пропустить", () => Next(skip: true)) : null,
            Ui.Push(Step == 4 ? "Готово" : Step == 2 && !Loading && Lacking() ? "Скачать и продолжить" : "Далее", () => Next(skip: false), look: "accent").With(b => b.IsEnabled = Step != 1 || apps.Count > 0));
        foot.Child = row;
        Tick();
    }

    private void Next(bool skip) => shell.Try(async () =>
    {
        switch (Step)
        {
            case 1:
                await Hub.Set(("apps", new JsonArray([.. apps.Select(a => (JsonNode)a)])));
                break;
            case 2:
                await Hub.Set(("model", model));
                await Api.Ask("fetch", ("ids", new JsonArray(model)));
                await Hub.Refresh();
                break;
            case 3 when !skip:
                await Hub.Set(("summary", via.Length == 0 ? null : Own() ?? new JsonObject { ["via"] = via }));
                break;
            case 4:
                await Hub.Set(("setup_done", true));
                break;
        }

        Go(Step + 1);
    });

    /// <summary>Настройка того же сервиса с выбранной раньше моделью.</summary>
    private JsonNode? Own() => Hub.Settings?["summary"] is { } was && was.Str("via") == via ? was.DeepClone() : null;

    private static bool Loading => Hub.Work?["fetch"].List("ids").Any() == true;

    private bool Lacking() => Api.Call("models") is { } all && (all.List("text").Any(m => m.Str("id") == model && !m.Is("ready")) || !all["speech"].Is("ready") || !all["voices"].Is("ready"));

    private static void Say_(StackPanel body, string title, string text)
    {
        body.Children.Add(Ui.Title(title));
        body.Children.Add(Ui.Text(text, color: "text2"));
    }

    private static Border Choice(FrameworkElement box, FrameworkElement? icon, string name, string about, FrameworkElement? end, bool on)
    {
        var words = Ui.Column(2, Ui.Text(name), Ui.Text(about, 12, "text2"));
        foreach (var e in new[] { box, icon, words, end })
        {
            if (e is not null)
            {
                e.VerticalAlignment = VerticalAlignment.Center;
            }
        }

        var card = Ui.Box(Ui.Columns(14, icon is null ? "20 0 * auto" : "20 auto * auto", box, icon, words, end));
        card.Padding = new Thickness(16, 10, 16, 10);
        card.MinHeight = 60;
        if (on)
        {
            card.BorderBrush = Paint.Of("accent");
        }

        return card;
    }

    private static CheckBox Check(string name, bool on, Action<bool> act)
    {
        var box = new CheckBox { IsChecked = on, MinWidth = 0, Width = 20, Padding = new Thickness(0) }.Named(name);
        box.Click += (_, _) => Hub.Safely("выбор", () => act(box.IsChecked == true));
        return box;
    }

    private RadioButton Radio(string group, string name, bool on, Action act)
    {
        var box = new RadioButton { IsChecked = on, MinWidth = 0, Width = 20, Padding = new Thickness(0), GroupName = $"{group}{turn}" }.Named(name);
        box.Click += (_, _) => Hub.Safely("выбор", act);
        return box;
    }

    // ---------- шаги ----------

    private void Apps(StackPanel body)
    {
        Say_(body, "Какие программы записывать", "Reco запишет каждый разговор в отмеченных программах, даже если встречи нет в календаре." + (known.Count > 0 ? " Список составлен по тому, что уже занимало микрофон на этом ПК." : ""));
        void Add() => shell.Try(async () =>
        {
            if (await SettingsPage.Choose(shell) is { } p)
            {
                Hub.Remember(p.Exe, p.Name, p.Path!);
                apps.Add(p.Exe);
                if (known.All(k => !SettingsPage.Same(k.Exe, p.Exe)))
                {
                    known.Insert(0, p);
                }

                Draw();
            }
        });
        if (known.Count == 0)
        {
            body.Children.Add(Ui.Box(Ui.Empty(Glyph.Mic, "Программ для созвонов не нашлось", "Windows пока не помнит, кто занимал микрофон. Выбери программу сам или начни созвон, и она появится здесь.", Ui.Push("Выбрать программу…", Add, Glyph.Add))));
            return;
        }

        var list = Ui.Column(4);
        foreach (var p in known.Take(12))
        {
            list.Children.Add(Choice(Check(p.Name, apps.Contains(p.Exe), on =>
            {
                if (on) apps.Add(p.Exe); else apps.Remove(p.Exe);
                Draw();
            }), Ui.AppIcon(p.Exe, 28, p.Path), p.Name, $"Микрофон: {SettingsPage.Used(p.Used)}", null, false));
        }

        body.Children.Add(list);
        body.Children.Add(Ui.Push("Другая программа…", Add, Glyph.Add));
    }

    private void Models(StackPanel body)
    {
        Say_(body, "Чем расшифровывать", "Модель работает на этом ПК, звук никуда не отправляется. Скачивание идёт в фоне, настройку можно продолжать.");
        var list = Ui.Column(4);
        var all = Api.Call("models");
        foreach (var (m, i) in all.List("text").Select((m, i) => (m, i)))
        {
            var id = m.Str("id")!;
            list.Children.Add(Choice(Radio("model", m.Str("name")!, model == id, () => { model = id; Draw(); }), null, m.Str("name")! + (i == 0 ? ", рекомендую" : ""), m.Str("about")!, Ui.Text(m.Is("ready") ? "скачана" : Say.Size(m.Num("bytes")), color: "text2", wrap: false), model == id));
        }

        body.Children.Add(list);
        body.Children.Add(Ui.Text($"Вместе с ней нужны поиск речи, разделение и узнавание голосов, ещё {Say.Size(all?["speech"].Num("bytes") + all?["voices"].Num("bytes") + all?["people"].Num("bytes") ?? 0)}.", 12, "text2"));
        if (Loading)
        {
            body.Children.Add(Load());
        }
    }

    private Border Load()
    {
        var bar = new ProgressBar { Maximum = 100 };
        var (what, percent) = (Ui.Text("Скачиваю модели"), Ui.Text("", color: "text2", wrap: false));
        live.Add(() =>
        {
            what.Text = Hub.Work?["fetch"].Is("waiting") == true ? "Скачивание прервалось, пробую снова" : "Скачиваю модели";
            bar.Value = (Hub.Work?["fetch"].Num("part") ?? 0) * 100;
            percent.Text = Loading ? $"{bar.Value:0} %" : "готово";
        });
        return Ui.Box(Ui.Column(8, Ui.Columns(8, "* auto", what, percent), bar), 14);
    }

    private void Summary(StackPanel body)
    {
        Say_(body, "Кто готовит итоги", "Итоги делает языковая модель по готовой расшифровке. Ей передаются текст, тема, участники и время встречи.");
        var list = Ui.Column(4);
        foreach (var (id, name, about, _) in Services.All.Append(("", "Без итогов", "Только расшифровка, итоги можно включить позже", false)))
        {
            var on = via == id;
            list.Children.Add(Choice(Radio("sum", name, on, () => { via = id; said = null; Draw(); }), null, name, about, on && id.Length > 0 ? Ui.Push("Проверить", Try) : null, on));
        }

        body.Children.Add(list);
        if (Services.All.FirstOrDefault(s => s.Id == via).Key)
        {
            var has = Api.Call("key", ("name", via))?.GetValue<bool>() == true;
            var key = new PasswordBox { Header = "Ключ", PlaceholderText = has ? "Ключ уже сохранён" : "Вставь ключ" };
            var service = via;
            key.LostFocus += (_, _) => shell.Try(async () =>
            {
                if (key.Password.Trim().Length > 0)
                {
                    await Api.Run("key", ("name", service), ("value", key.Password));
                    key.Password = "";
                    key.PlaceholderText = "Ключ сохранён";
                }
            });
            body.Children.Add(key);
        }

        if (said is not null)
        {
            Ui.Move(said, body);
        }
    }

    private void Try()
    {
        said = Ui.Bar("wait", null, "Отправляю короткий запрос…");
        Draw();
        var service = via;
        shell.Try(async () =>
        {
            UIElement answer;
            try
            {
                await Hub.Set(("summary", Own() ?? new JsonObject { ["via"] = via }));
                var ms = (await Api.Ask("check", ("what", "summary"))).Num("ms");
                answer = Ui.Bar("ok", null, $"Ответ получен за {ms / 1000:0.#} с, итоги будут работать.");
            }
            catch (RecoException e)
            {
                answer = Ui.Bar("err", "Не получилось", Say.Cap(e.Message) + ".");
            }

            if (service == via && Step == 3)
            {
                said = answer;
                Draw();
            }
        });
    }

    private void Calendars(StackPanel body)
    {
        Say_(body, "Откуда брать тему и участников", "Календарь подсказывает только название встречи и людей. На запуск записи он не влияет.");
        var state = new Border { Child = Ui.Bar("wait", null, "Ищу WinCal…") };
        var list = Ui.Column(4);
        body.Children.Add(state);
        body.Children.Add(list);
        void Ask() => shell.Try(async () =>
        {
            var now = turn;
            var (all, _, _) = await SettingsPage.WinCal();
            if (now != turn)
            {
                return;
            }

            list.Children.Clear();
            state.Child = all is null
                ? Ui.Bar("warn", "WinCal не отвечает", "Записывать созвоны можно и без него: темы подставятся, когда он появится.", Ui.Push("Проверить снова", Ask))
                : Ui.Bar("ok", null, $"WinCal подключён, {Say.Count(all.Count, "календарь", "календаря", "календарей")}.");
            foreach (var c in (all ?? []).OrderByDescending(c => c.Num("week")))
            {
                list.Children.Add(SettingsPage.CalendarRow(c, shell, card: true));
            }
        });
        Ask();
    }

    private void Ready(StackPanel body)
    {
        var done = Ui.Column(12, Ui.Sign("idle", 48), Ui.Title("Reco готов"), Ui.Text("Он ждёт созвон в трее рядом с часами. Во время записи значок станет красным, а после встречи придут итоги.", color: "text2").With(t => t.TextAlignment = TextAlignment.Center));
        if (Loading)
        {
            var text = Ui.Text("", color: "text2").With(t => t.TextAlignment = TextAlignment.Center);
            live.Add(() => text.Text = Loading ? $"Модели ещё скачиваются: {(Hub.Work?["fetch"].Num("part") ?? 0) * 100:0} %. Записывать уже можно." : "Модели скачаны.");
            done.Children.Add(text);
        }

        var import = new Border();
        done.Children.Add(import);
        done.Children.Add(Ui.Push("Открыть записи", shell.ShowRecords, look: "accent"));
        foreach (var item in Ui.Kids(done))
        {
            item.HorizontalAlignment = HorizontalAlignment.Center;
            item.MaxWidth = 460;
        }

        done.Padding = new Thickness(0, 60, 0, 0);
        body.Children.Add(done);
        shell.Try(async () =>
        {
            var n = (int)(await Api.Ask("import", ("from", SettingsPage.Amanu), ("count", true))).Num("found");
            if (n > 0)
            {
                import.Child = Ui.Bar("info", null, $"Нашлись записи Amanu: {n}. Их расшифровки и итоги можно перенести.", Ui.Push("Открыть хранение", () => shell.ShowSettings("keep")));
            }
        });
    }
}
