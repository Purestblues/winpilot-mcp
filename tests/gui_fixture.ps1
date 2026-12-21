Add-Type -AssemblyName PresentationFramework
Add-Type -AssemblyName PresentationCore
Add-Type -AssemblyName WindowsBase
[xml]$xaml = @'
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
        xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
        Title="WinPilot Batch Verification" Width="620" Height="660" WindowStartupLocation="CenterScreen">
  <StackPanel Margin="24">
    <TextBlock Text="WinPilot batch verification" FontSize="22" Margin="0,0,0,16"/>
    <TextBlock Text="User name"/>
    <TextBox x:Name="UserName" AutomationProperties.Name="User name" Text="Before" Margin="0,4,0,12"/>
    <CheckBox x:Name="AutoStart" Content="Automatic startup" Margin="0,0,0,12"/>
    <Button x:Name="SaveBtn" Content="Save" Height="32"/>
    <TextBlock x:Name="Status" Text="Ready" Margin="0,12,0,4"/>
    <TextBlock x:Name="SaveCount" Text="Saves: 0"/>
    <StackPanel Orientation="Horizontal" Margin="0,16,0,12">
      <Button x:Name="DuplicateA" Content="Duplicate" Width="130"/>
      <Button x:Name="DuplicateB" Content="Duplicate" Width="130" Margin="12,0,0,0"/>
    </StackPanel>
    <Button x:Name="DisabledBtn" Content="Disabled" IsEnabled="False"/>
    <TextBox x:Name="ReadOnlyInput" Text="Read only" IsReadOnly="True" Margin="0,12,0,12"/>
    <PasswordBox x:Name="Secret" AutomationProperties.Name="Password"/>
    <TextBlock x:Name="HiddenStatus" Text="Hidden" Visibility="Collapsed"/>
    <StackPanel x:Name="DynamicPanel" Margin="0,12,0,4">
      <TextBox x:Name="DynamicInput" Text="Original"/>
    </StackPanel>
    <StackPanel Orientation="Horizontal">
      <Button x:Name="ReplaceBtn" Content="Replace control" Width="150"/>
      <Button x:Name="AddDuplicateBtn" Content="Add duplicate" Width="150" Margin="12,0,0,0"/>
    </StackPanel>
  </StackPanel>
</Window>
'@
$form = [Windows.Markup.XamlReader]::Load([System.Xml.XmlNodeReader]::new($xaml))
$form.Title = "WinPilot Batch Verification $PID"
$status = $form.FindName('Status')
$counter = $form.FindName('SaveCount')
$save = $form.FindName('SaveBtn')
$script:saves = 0
$timer = [Windows.Threading.DispatcherTimer]::new()
$timer.Interval = [TimeSpan]::FromMilliseconds(220)
$timer.Add_Tick({
    $timer.Stop()
    $status.Text = 'Saved'
    $save.IsEnabled = $true
})
$save.Add_Click({
    $script:saves++
    $counter.Text = "Saves: $script:saves"
    $status.Text = 'Saving'
    $save.IsEnabled = $false
    $timer.Start()
})
$dynamicPanel = $form.FindName('DynamicPanel')
$form.FindName('ReplaceBtn').Add_Click({
    $dynamicPanel.Children.Clear()
    $input = [Windows.Controls.TextBox]::new()
    [Windows.Automation.AutomationProperties]::SetAutomationId($input, 'DynamicInput')
    $input.Text = 'Replacement'
    $dynamicPanel.Children.Add($input) | Out-Null
})
$form.FindName('AddDuplicateBtn').Add_Click({
    $input = [Windows.Controls.TextBox]::new()
    [Windows.Automation.AutomationProperties]::SetAutomationId($input, 'DynamicInput')
    $input.Text = 'Duplicate'
    $dynamicPanel.Children.Add($input) | Out-Null
})
$form.Add_ContentRendered({
    $helper = [Windows.Interop.WindowInteropHelper]::new($form)
    [Console]::WriteLine(('0x{0:X}' -f $helper.Handle.ToInt64()))
    [Console]::Out.Flush()
})
$form.ShowDialog() | Out-Null
