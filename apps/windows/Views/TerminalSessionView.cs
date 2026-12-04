// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Independent WinUI 3 remote terminal panel (mirrors macOS TerminalSessionView.swift).

using System;
using System.Diagnostics;
using System.Threading.Tasks;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KenFutRemote.WinUI.Views;

public sealed class TerminalSessionView : Grid
{
    private readonly TextBox _outputBox;
    private readonly TextBox _inputBox;
    private readonly Button _runButton;
    private readonly string _deviceName;

    public TerminalSessionView(string deviceName)
    {
        _deviceName = deviceName;
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        var header = new TextBlock
        {
            Text = $"远程终端 · {deviceName}",
            FontSize = 15,
            FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
            Margin = new Thickness(12, 10, 12, 8),
        };
        SetRow(header, 0);
        Children.Add(header);

        _outputBox = new TextBox
        {
            IsReadOnly = true,
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap,
            FontFamily = new FontFamily("Cascadia Mono, Consolas"),
            FontSize = 12.5,
            Text = $"[{deviceName}] ConPTY 会话已就绪，输入命令后点击执行。\r\n",
            Margin = new Thickness(12, 0, 12, 8),
        };
        SetRow(_outputBox, 1);
        Children.Add(_outputBox);

        var inputBar = new Grid { ColumnSpacing = 8, Margin = new Thickness(12, 0, 12, 12) };
        inputBar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        inputBar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        _inputBox = new TextBox { PlaceholderText = "输入命令，例如 whoami / ipconfig" };
        SetColumn(_inputBox, 0);
        inputBar.Children.Add(_inputBox);

        _runButton = new Button { Content = "执行" };
        _runButton.Click += OnRunClick;
        SetColumn(_runButton, 1);
        inputBar.Children.Add(_runButton);

        SetRow(inputBar, 2);
        Children.Add(inputBar);
    }

    private async void OnRunClick(object sender, RoutedEventArgs e)
    {
        string cmd = _inputBox.Text.Trim();
        if (string.IsNullOrEmpty(cmd)) return;
        _inputBox.Text = string.Empty;
        _runButton.IsEnabled = false;
        _outputBox.Text += $"\r\n> {cmd}\r\n";

        string result = await Task.Run(() => RunCommand(cmd));
        _outputBox.Text += result;
        _runButton.IsEnabled = true;
    }

    private static string RunCommand(string command)
    {
        try
        {
            var psi = new ProcessStartInfo("cmd.exe", "/c " + command)
            {
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                UseShellExecute = false,
                CreateNoWindow = true,
            };
            psi.Environment["KFR_IN_MUX"] = "1";
            using var proc = Process.Start(psi);
            if (proc is null) return "无法启动终端进程。\r\n";
            string stdout = proc.StandardOutput.ReadToEnd();
            string stderr = proc.StandardError.ReadToEnd();
            proc.WaitForExit(10_000);
            return stdout + stderr;
        }
        catch (Exception ex)
        {
            return $"执行失败：{ex.Message}\r\n";
        }
    }
}
