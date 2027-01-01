# Only send pointer events to the window of the process under test.
if (-not ('DevetTestPointer' -as [type])) {
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class DevetTestPointer {
    [StructLayout(LayoutKind.Sequential)]
    private struct Point {public int X,Y;}
    [DllImport("user32.dll")] private static extern bool ScreenToClient(IntPtr hwnd,ref Point pt);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd,out uint pid);
    [DllImport("user32.dll", EntryPoint="PostMessageW")] private static extern bool PostMessage(IntPtr hwnd,uint msg,IntPtr w,IntPtr l);
    // Only post Delete to the isolated editor window in the test fixture.
    public static void DeleteKey(IntPtr hwnd, uint expected) {
        uint pid;
        if (GetWindowThreadProcessId(hwnd,out pid)==0 || pid!=expected ||
            !PostMessage(hwnd,0x0100,(IntPtr)0x2E,(IntPtr)0x01530001) ||
            !PostMessage(hwnd,0x0101,(IntPtr)0x2E,(IntPtr)unchecked((int)0xC1530001)))
            throw new Exception("Delete key event failed");
    }
    public static void Send(IntPtr hwnd,uint expected,int x,int y,uint msg,int buttons){
        uint pid;
        var p=new Point{X=x,Y=y};
        if(GetWindowThreadProcessId(hwnd,out pid)==0 || pid!=expected || !ScreenToClient(hwnd,ref p) ||
            !PostMessage(hwnd,msg,(IntPtr)buttons,(IntPtr)((p.X&65535)|(p.Y<<16)))) throw new Exception("Drag event failed");
    }
}
"@
}
