using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace Reco.App;

/// <summary>Чем кончилась проверка сервиса. Живёт дольше карточки: раздел за это время могли перерисовать.</summary>
public sealed class Checked
{
    /// <summary>Вид: wait, ok, err.</summary>
    public string Look = "wait";
    public string Text = "Проверяю…";
    /// <summary>Перерисовывает строку в карточке, которая сейчас на экране.</summary>
    public Action? Show;
}

/// <summary>Карточка того, кто готовит итоги: сервис, ключ, модель, рассуждения, проверка. Макет prototype/ui/summary.html.</summary>
public sealed class ServiceTile
{
    private readonly Shell shell;
    private readonly string key, via, role;
    private readonly bool backup;
    private readonly Dictionary<string, Checked> checks;
    private readonly Func<bool> here;
    private readonly Border source = new(), state = new() { VerticalAlignment = VerticalAlignment.Center };

    /// <param name="pick">Человек выбрал другой сервис, пустая строка — никакой.</param>
    /// <param name="here">Раздел ещё на экране.</param>
    public ServiceTile(Shell shell, string key, Dictionary<string, Checked> checks, Action<string> pick, Func<bool> here)
    {
        (this.shell, this.key, this.checks, this.here) = (shell, key, checks, here);
        backup = key == "summary_backup";
        role = backup ? "Запасной" : "Основной";
        via = Hub.Settings?[key].Str("via") ?? "";
        var (_, _, about, needsKey) = Services.All.FirstOrDefault(s => s.Id == via);
        var who = Ui.Pick($"{role}: сервис", Services.All.Select(s => (s.Id, s.Name)).Append(("", backup ? "Не нужен" : "Не готовить")), via, pick).With(Wide);
        var body = Ui.Column(18, Ui.Column(0, Ui.Text(role, 16, bold: true), Ui.Text(backup ? "Включится, если основной не ответил" : "Готовит итоги каждой встречи", 12, "text2")),
            Ui.Column(6, Ui.Text("Сервис"), who, source));
        body.Padding = new Thickness(20, 16, 20, 18);
        View = Ui.Rows("* auto", body);
        (View.Background, View.BorderBrush, View.BorderThickness, View.CornerRadius) = (Paint.Of("card"), Paint.Of("stroke"), new Thickness(1), new CornerRadius(8));
        if (via.Length == 0)
        {
            body.Children.Add(Ui.Text(backup ? "Не ответит основной — Reco повторит запрос позже" : "Встречи останутся с расшифровкой, без итогов", color: "text2"));
            return;
        }

        var choice = new ModelChoice(shell, key, role, () =>
        {
            // прежний ответ был о другой модели
            checks.Remove(key);
            Say_();
        }, here);
        if (needsKey)
        {
            Key(choice.Reload, Api.Call("key", ("name", via))?.GetValue<bool>() == true);
        }
        else
        {
            source.Fill(Ui.Text(about, 12, "text2"));
        }

        if (choice.Address is { } address)
        {
            body.Children.Add(address);
        }

        body.Children.Add(choice.View);
        var foot = new Border
        {
            Child = Ui.Columns(12, "* auto", state, Ui.Push("Проверить", Check).Named($"Проверить: {role.ToLowerInvariant()}")),
            BorderBrush = Paint.Of("divider"), BorderThickness = new Thickness(0, 1, 0, 0), Padding = new Thickness(20, 12, 20, 13),
        };
        Grid.SetRow(foot, 1);
        View.Children.Add(foot);
        if (checks.TryGetValue(key, out var said))
        {
            said.Show = Say_;
        }

        Say_();
    }

    public Grid View { get; }

    /// <summary>Поле на всю ширину карточки.</summary>
    public static void Wide(FrameworkElement e) => e.HorizontalAlignment = HorizontalAlignment.Stretch;

    /// <summary>Ставит карточки рядом, в узком месте — друг под друга.</summary>
    public static Grid Pair(ServiceTile one, ServiceTile two)
    {
        var grid = Ui.Columns(12, "* *", one.View, two.View);
        grid.RowSpacing = 12;
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        void Fit(double width)
        {
            var narrow = width < 600;
            Grid.SetRow(two.View, narrow ? 1 : 0);
            Grid.SetColumn(two.View, narrow ? 0 : 1);
            foreach (var tile in new[] { one.View, two.View })
            {
                Grid.SetColumnSpan(tile, narrow ? 2 : 1);
            }

            // пустая вторая строка не должна оставлять отступ
            grid.RowSpacing = narrow ? 12 : 0;
        }

        grid.SizeChanged += (_, e) => Hub.Safely("карточки", () => Fit(e.NewSize.Width));
        return grid;
    }

    /// <summary>Сохранённый ключ занимает строку, поле появляется, когда оно нужно.</summary>
    private void Key(Action saved, bool has, bool focus = false)
    {
        if (has)
        {
            var change = Ui.Plain(Ui.Text("Заменить", 12, "accenttext"), () => Key(saved, false, focus: true)).Named($"{role}: заменить ключ");
            (change.Padding, change.MinHeight, change.MinWidth, change.Margin) = (new Thickness(4, 0, 4, 0), 0, 0, new Thickness(2, 0, 0, 0));
            source.Fill(Ui.Row(0, Ui.Text("Ключ сохранён в Windows", 12, "text2"), change));
            return;
        }

        var box = new PasswordBox { PlaceholderText = "Вставь ключ" }.Named($"{role}: ключ");
        if (focus)
        {
            box.Loaded += (_, _) => box.Focus(FocusState.Programmatic);
        }

        source.Fill(Ui.Columns(8, "* auto", box, Ui.Push("Сохранить", () => shell.Try(async () =>
        {
            if (box.Password.Trim().Length == 0)
            {
                return;
            }

            await Api.Run("key", ("name", via), ("value", box.Password));
            shell.Toast("Ключ сохранён в хранилище учётных данных Windows");
            if (here())
            {
                checks.Remove(key);
                Say_();
                Key(saved, true);
                saved();
            }
        })).Named($"{role}: сохранить ключ")));
    }

    private void Say_()
    {
        var said = checks.GetValueOrDefault(key);
        var (color, glyph) = said?.Look switch { "ok" => ("success", Glyph.Check), "err" => ("critical", Glyph.Error), _ => ("text2", "") };
        var words = Ui.Text(said?.Text ?? "Ещё не проверялся", color: color);
        if (said is null)
        {
            state.Child = words;
            return;
        }

        FrameworkElement sign = said.Look == "wait" ? Ui.Ring(14) : Ui.Icon(glyph, 14, color);
        (sign.VerticalAlignment, sign.Margin) = (VerticalAlignment.Top, new Thickness(0, 3, 0, 0));
        state.Child = Ui.Columns(8, "auto *", sign, words);
    }

    private void Check()
    {
        var mine = checks[key] = new Checked { Show = Say_ };
        Say_();
        shell.Try(async () =>
        {
            try
            {
                var ms = (await Api.Ask("check", ("what", backup ? "backup" : "summary"))).Num("ms");
                (mine.Look, mine.Text) = ("ok", $"Отвечает, {ms / 1000:0.#} с");
            }
            catch (RecoException e)
            {
                (mine.Look, mine.Text) = ("err", Say.Cap(e.Message));
            }

            // пока сервис думал, могли выбрать другой
            if (here() && ReferenceEquals(checks.GetValueOrDefault(key), mine))
            {
                mine.Show?.Invoke();
            }
        });
    }
}

/// <summary>Шкала из делений, закрашенных до выбранного. Мышь нажимает деление, стрелки двигают выбор.</summary>
public sealed class Scale
{
    private readonly List<(Button Button, Border Bar)> steps = [];
    private readonly Action<int> act;

    /// <param name="now">Выбранное деление, -1 — никакое.</param>
    public Scale(string name, IReadOnlyList<string> names, int now, Action<int> act)
    {
        (this.act, At) = (act, now);
        View = Ui.Columns(3, string.Join(' ', names.Select(_ => "*")));
        for (var i = 0; i < names.Count; i++)
        {
            var n = i;
            var bar = new Border { Height = 6, VerticalAlignment = VerticalAlignment.Center, CornerRadius = new CornerRadius(i == 0 ? 3 : 1, i == names.Count - 1 ? 3 : 1, i == names.Count - 1 ? 3 : 1, i == 0 ? 3 : 1) };
            var button = Ui.Plain(bar, () => Go(n)).Named($"{name}: {names[i].ToLowerInvariant()}");
            (button.Padding, button.MinWidth, button.MinHeight, button.Height) = (new Thickness(0), 0, 0, 24);
            (button.HorizontalAlignment, button.HorizontalContentAlignment, button.VerticalContentAlignment) = (HorizontalAlignment.Stretch, HorizontalAlignment.Stretch, VerticalAlignment.Center);
            foreach (var part in new[] { "ButtonBackgroundPointerOver", "ButtonBackgroundPressed" })
            {
                button.Resources[part] = new SolidColorBrush(Microsoft.UI.Colors.Transparent);
            }

            ToolTipService.SetToolTip(button, names[i]);
            button.PointerEntered += (_, _) => bar.Height = 10;
            button.PointerExited += (_, _) => bar.Height = 6;
            button.KeyDown += (_, e) => Hub.Safely("шкала", () =>
            {
                var to = e.Key switch { VirtualKey.Left or VirtualKey.Down => At - 1, VirtualKey.Right or VirtualKey.Up => At + 1, VirtualKey.Home => 0, VirtualKey.End => steps.Count - 1, _ => -9 };
                if (to == -9)
                {
                    return;
                }

                e.Handled = true;
                Go(Math.Clamp(to, 0, steps.Count - 1));
                steps[At].Button.Focus(FocusState.Keyboard);
            });
            steps.Add((button, bar));
            Grid.SetColumn(button, i);
            View.Children.Add(button);
        }

        Draw();
    }

    public Grid View { get; }

    public int At { get; private set; }

    private void Go(int to)
    {
        if (to != At)
        {
            At = to;
            Draw();
            act(to);
        }
    }

    private void Draw()
    {
        for (var i = 0; i < steps.Count; i++)
        {
            var (button, bar) = steps[i];
            bar.Background = Paint.Of(i <= At ? "accent" : "track");
            // Tab останавливается на шкале один раз
            button.IsTabStop = i == Math.Max(0, At);
            AutomationProperties.SetItemStatus(button, i == At ? "выбрано" : "");
        }
    }
}
