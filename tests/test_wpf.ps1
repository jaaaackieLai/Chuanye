Add-Type -AssemblyName PresentationFramework
$w = New-Object Windows.Window; $w.Title = 'CY||'; $w.Width = 600; $w.Height = 300; $w.Topmost = $true
$t = New-Object Windows.Controls.TextBox; $t.FontSize = 24; $w.Content = $t
$t.Add_TextChanged({ $w.Title = 'CY|' + $t.Text + '|' }); $w.Add_ContentRendered({ $w.Activate(); $t.Focus() })
[void]$w.ShowDialog()
