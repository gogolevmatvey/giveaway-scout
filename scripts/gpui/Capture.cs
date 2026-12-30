using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class ScoutCapture {
    [StructLayout(LayoutKind.Sequential)] struct R { public int l,t,r,b; }
    delegate bool Visit(IntPtr hwnd,IntPtr ignored);
    [DllImport("user32.dll")] static extern bool EnumWindows(Visit cb,IntPtr data);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h,out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h,out R r);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h,out R r);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h,ref Point p);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr mode);
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool GetCursorPos(out Point p);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x,int y);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h,IntPtr after,int x,int y,int w,int height,uint flags);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc,uint flags);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h,uint msg,IntPtr w,IntPtr l);
    [DllImport("user32.dll")] static extern bool SystemParametersInfo(uint action,uint arg,out R r,uint flags);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point p);
    [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr h,uint flags);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd,StringBuilder output,int cap);
    [DllImport("dwmapi.dll")] static extern int DwmFlush();
    static Point cursor;
    static IntPtr previous;
    static R work;
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern bool EnumDisplaySettings(string device,int mode,[In,Out] byte[] dm);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern int ChangeDisplaySettings(byte[] dm,int flags);
    static byte[] original;
    static string modes="";
    static byte[] ReadMode(int index){
        byte[] dm=new byte[220];dm[68]=220;
        return EnumDisplaySettings(null,index,dm)?dm:null;
    }
    static void SetMode(byte[] dm){
        Buffer.BlockCopy(BitConverter.GetBytes(0x180000),0,dm,72,4);
        int result=ChangeDisplaySettings(dm,4);
        if(result!=0)throw new Exception("Display switch failed, status "+result);
        Thread.Sleep(520);
    }
    static void FitDesktop(int w,int height){
        var old=ReadMode(-1);
        if(old==null)throw new Exception("Cannot read desktop mode");
        if(BitConverter.ToInt32(old,172)>=w+16 && BitConverter.ToInt32(old,176)>=height+90)return;
        byte[] best=null;int min=int.MaxValue;
        for(int i=0;i<1000;i++){
            var mode=ReadMode(i);
            if(mode==null)break;
            int width=BitConverter.ToInt32(mode,172),h=BitConverter.ToInt32(mode,176);
            if(!modes.Contains(width+"x"+h+" "))modes+=width+"x"+h+" ";
            if(width>=w+16&&h>=height+90&&width*h<min&&BitConverter.ToInt32(mode,168)==32){best=mode;min=width*h;}
        }
        if(best!=null){
            original=old;
            SetMode(best);
        }
    }
    public static void Begin(int width,int height){
        SetThreadDpiAwarenessContext(new IntPtr(-4));
        FitDesktop(width,height);
        if(!SystemParametersInfo(0x30,0,out work,0))throw new Exception("No work area");
        previous=GetForegroundWindow(); GetCursorPos(out cursor);
        SetCursorPos(work.l,work.b);
    }
    public static void End(){if(original!=null)SetMode(original);SetCursorPos(cursor.X,cursor.Y);if(previous!=IntPtr.Zero)SetForegroundWindow(previous);}
    public static string Desktop(){return (work.r-work.l)+"x"+(work.b-work.t);}
    public static void Close(IntPtr h){PostMessage(h,0x10,IntPtr.Zero,IntPtr.Zero);}
    public static string Caption(IntPtr h){var s=new StringBuilder(160);GetWindowText(h,s,s.Capacity);return s.ToString();}
    public static IntPtr WaitWindow(Process p) {
        var clock=Stopwatch.StartNew();
        IntPtr found=IntPtr.Zero;
        while(clock.Elapsed.TotalSeconds<16){
            if(p.HasExited)throw new Exception("App exited before it showed a window, exit code "+p.ExitCode);
            EnumWindows(delegate(IntPtr h, IntPtr unused) {
                uint pid; R c;
                GetWindowThreadProcessId(h,out pid);
                if(pid==p.Id && IsWindowVisible(h) && GetClientRect(h,out c) && c.r>=300 && c.b>=200) {
                    found=h; return false;
                }
                return true;
            },IntPtr.Zero);
            if(found!=IntPtr.Zero)return found;
            Thread.Sleep(35);
        }
        throw new TimeoutException("No visible app window");
    }
    static Rectangle Area(IntPtr h){
        R c; Point o=Point.Empty;
        if(!GetClientRect(h,out c) || !ClientToScreen(h,ref o))throw new Exception("Client not available");
        return new Rectangle(o.X,o.Y,c.r,c.b);
    }
    static void Position(IntPtr h,int x,int y,int w,int height) {
        R frame;
        if(!GetWindowRect(h,out frame))throw new Exception("Unknown frame");
        var c=Area(h);
        if(!SetWindowPos(h,new IntPtr(-1),frame.l+x-c.Left,frame.t+y-c.Top,frame.r-frame.l+w-c.Width,frame.b-frame.t+height-c.Height,0x40))throw new Exception("Resize failed");
        DwmFlush();
    }
    public static void Resize(IntPtr h,int w,int height) {
        SetForegroundWindow(h);
        Thread.Sleep(120);
        for(int i=0;i<3;i++){
            Position(h,work.l,work.t,w,height);
            Thread.Sleep(100);
            var c=Area(h);
            if(c.Width==w&&c.Height==height)return;
        }
        throw new Exception("Requested "+w+"x"+height+", got "+Area(h)+" modes="+modes);
    }
    public static void Wheel(IntPtr h,int x,int y,int steps){
        Rectangle r=Area(h);Point p=new Point(x+r.X,y+r.Y);
        if(!r.Contains(p)||GetForegroundWindow()!=h||GetAncestor(WindowFromPoint(p),2)!=h)throw new Exception("Wheel location");
        SetCursorPos(p.X,p.Y);Thread.Sleep(95);
        for(int i=0;i<Math.Abs(steps);i++){mouse_event(0x800,0,0,unchecked((uint)(120*Math.Sign(steps))),UIntPtr.Zero);Thread.Sleep(30);}
        Thread.Sleep(150);SetCursorPos(work.l,work.b);
    }
    public static void TypeOne(IntPtr h){
        if(GetForegroundWindow()!=h)throw new Exception("Input focus lost");
        keybd_event(17,0,0,UIntPtr.Zero);keybd_event(65,0,0,UIntPtr.Zero);keybd_event(65,0,2,UIntPtr.Zero);keybd_event(17,0,2,UIntPtr.Zero);
        Thread.Sleep(125);
        if(GetForegroundWindow()!=h)throw new Exception("Input focus lost");
        keybd_event(49,0,0,UIntPtr.Zero);keybd_event(49,0,2,UIntPtr.Zero);
    }
    public static void Popup(IntPtr h,int w,int height,string file){
        var r=Area(h);IntPtr focus=GetForegroundWindow();
        if(!(focus==h||GetAncestor(focus,3)==h)||w!=r.Width||height!=r.Height)throw new Exception("Unexpected confirmation owner");
        using(var b=new Bitmap(w,height,PixelFormat.Format24bppRgb)){
            using(var g=Graphics.FromImage(b)){
                DwmFlush();g.CopyFromScreen(r.Location,Point.Empty,r.Size);
            }
            if(focus!=GetForegroundWindow()||!Valid(b))throw new Exception("Invalid confirmation");
            b.Save(file,ImageFormat.Png);
        }
        keybd_event(27,0,0,UIntPtr.Zero);keybd_event(27,0,2,UIntPtr.Zero);
        Thread.Sleep(520);
        Check(h,w,height);
    }
    public static void Check(IntPtr h,int w,int height){
        if(!IsWindowVisible(h)||Area(h).Width!=w||Area(h).Height!=height||GetForegroundWindow()!=h)throw new Exception("Capture window changed");
    }
    static bool Valid(Bitmap b){
        int dark=0,light=0,count=0;
        for(int y=0;y<b.Height;y+=4)for(int x=0;x<b.Width;x+=4){
            Color c=b.GetPixel(x,y);count++;
            if(c.B>20&&c.B<125&&c.R<c.B)dark++;
            if(c.B>130)light++;
        }
        return dark>count/9 && light>count/900;
    }
    static void Tile(IntPtr h,Bitmap b){
        int w=b.Width,height=b.Height;
        int dx=Math.Min(w,work.r-work.l-14),dy=Math.Min(height,work.b-work.t-14);
        if(dx<200||dy<200)throw new Exception("Work area is too small");
        using(Graphics g=Graphics.FromImage(b)){
            for(int top=0;top<height;top+=dy)for(int left=0;left<w;left+=dx){
                int x=Math.Min(left,w-dx),y=Math.Min(top,height-dy);
                Position(h,work.l+7-x,work.t+7-y,w,height);
                Thread.Sleep(150);DwmFlush();
                var c=Area(h);
                var tile=new Rectangle(c.X+x,c.Y+y,dx,dy);
                if(c.Width!=w||c.Height!=height||tile.Left<work.l||tile.Top<work.t||tile.Right>work.r||tile.Bottom>work.b)
                    throw new Exception("Window outside visible work area");
                for(int iy=tile.Top+2;iy<tile.Bottom;iy+=60)for(int ix=tile.Left+2;ix<tile.Right;ix+=60){
                    if(GetAncestor(WindowFromPoint(new Point(ix,iy)),2)!=h)throw new Exception("Another surface obscures the client");
                }
                g.CopyFromScreen(tile.Location,new Point(x,y),tile.Size);
            }
        }
    }
    [DllImport("user32.dll")] static extern void mouse_event(uint flags,uint x,uint y,uint data,UIntPtr info);
    [DllImport("user32.dll")] static extern void keybd_event(byte key,byte scan,uint flags,UIntPtr info);
    public static void Click(IntPtr h,int x,int y) {
        var c=Area(h);
        Point p=new Point(c.Left+x,c.Top+y);
        if(!c.Contains(p))throw new Exception("Click falls outside GPUI");
        SetCursorPos(p.X,p.Y); Thread.Sleep(95);
        if(GetForegroundWindow()!=h || GetAncestor(WindowFromPoint(p),2)!=h)throw new Exception("GPUI is not the active target");
        mouse_event(2,0,0,0,UIntPtr.Zero);Thread.Sleep(40);mouse_event(4,0,0,0,UIntPtr.Zero);
        Thread.Sleep(35);SetCursorPos(work.l,work.b);
    }
    // Locate the thumb by its solid interior. Its height and position depend
    // on the language, selected country and measured notification rows.
    public static int ThumbY(string file,int x) {
        using(var b=new Bitmap(file)){
            int run=0;
            for(int y=0;y<b.Height;y++){
                run=(b.GetPixel(x,y).ToArgb()&0xffffff)==0x59667e ? run+1 : 0;
                if(run==18)return y-8;
            }
        }
        throw new Exception("No scrollbar at x="+x+" in "+file);
    }
    public static void DragThumb(IntPtr h,int x,int y,int endY) {
        var client=Area(h);
        var start=new Point(client.Left+x,client.Top+y);
        // Leave the track laterally while holding the button.
        var end=new Point(start.X-64,client.Top+endY);
        if(!client.Contains(start)||!client.Contains(end)||!SetCursorPos(start.X,start.Y))
            throw new Exception("Invalid drag position");
        Thread.Sleep(100);
        if(GetForegroundWindow()!=h||GetAncestor(WindowFromPoint(start),2)!=h)
            throw new Exception("Scrollbar is not in the active window");
        mouse_event(2,0,0,0,UIntPtr.Zero);
        try {
            for(int i=1;i<=8;i++){
                Thread.Sleep(55);
                if(GetForegroundWindow()!=h||!SetCursorPos(start.X+(end.X-start.X)*i/8,start.Y+(end.Y-start.Y)*i/8))
                    throw new Exception("Lost drag target");
            }
            Thread.Sleep(100);
        } finally {
            mouse_event(4,0,0,0,UIntPtr.Zero);
            Thread.Sleep(80);
            SetCursorPos(work.l,work.b);
        }
        Thread.Sleep(320);
    }
    public static void Escape(IntPtr h) {
        if(GetForegroundWindow()!=h)throw new Exception("Cannot send Escape to an inactive window");
        keybd_event(27,0,0,UIntPtr.Zero);keybd_event(27,0,2,UIntPtr.Zero);
    }
    public static int Changes(string file1,string file2,int x,int y,int w,int h){
        int n=0;
        using(var a=new Bitmap(file1))using(var b=new Bitmap(file2))
        for(int i=y;i<y+h;i++)for(int j=x;j<x+w;j++){
            var u=a.GetPixel(j,i);var v=b.GetPixel(j,i);
            if(Math.Abs(u.R-v.R)+Math.Abs(u.G-v.G)+Math.Abs(u.B-v.B)>22)n++;
        }
        return n;
    }
    public static void CheckEpicFrame(string file,int banner){
        using(var b=new Bitmap(file)){
            var dot=Color.FromArgb(banner);
            int matches=0;
            for(int y=20;y<135;y++)for(int x=20;x<68;x++){
                var c=b.GetPixel(x,y);
                if(Math.Abs(c.R-dot.R)<10 && Math.Abs(c.G-dot.G)<10 && Math.Abs(c.B-dot.B)<10)matches++;
            }
            if(matches<12)throw new Exception("Unexpected monitoring indicator: "+file);
            // A fallback card alone leaves Epic healthy. The mixed scene has
            // a red Epic feed error and a separate amber Steam News warning.
            // Only sample the right-aligned status labels. Subpixel rendering
            // on white source names can produce amber-looking edge pixels.
            int right=b.Width<900?260:b.Width<1000?274:304;
            int amber=0,red=0,green=0;
            for(int y=120;y<350;y++)for(int x=right-60;x<=right;x++){
                var c=b.GetPixel(x,y);
                if(c.R>225 && Math.Abs(c.G-208)<24 && Math.Abs(c.B-133)<20)amber++;
                if(c.R>225 && Math.Abs(c.G-162)<24 && Math.Abs(c.B-170)<20)red++;
                if(y<225 && Math.Abs(c.R-127)<20 && Math.Abs(c.G-214)<24 && Math.Abs(c.B-172)<20)green++;
            }
            bool mixed=banner==0xdf5b66;
            if((amber>=4)!=mixed || (red>=4)!=mixed || (green>=4)==mixed)
                throw new Exception("Unexpected source statuses (green="+green+", red="+red+", amber="+amber+"): "+file);
        }
    }
    public static void SaveWindowFrame(IntPtr h, string path){
        R rect;
        if(!GetWindowRect(h,out rect)) throw new Exception("No GPUI frame");
        using(var b=new Bitmap(rect.r-rect.l,rect.b-rect.t,PixelFormat.Format32bppRgb)){
            bool ok;
            using(Graphics g=Graphics.FromImage(b)){
                IntPtr dc=g.GetHdc(); try{ok=PrintWindow(h,dc,2);} finally{g.ReleaseHdc(dc);}
            }
            if(ok && Valid(b))b.Save(path,ImageFormat.Png);
        }
    }
    public static string Save(IntPtr h,int w,int height,string path) {
        return CaptureClient(h,w,height,path,null);
    }
    // Read-only checks can capture the app directly without input or focus.
    // Never fall back to the desktop when the test window is in the background.
    public static string SaveOwnedClient(Process app,IntPtr h,int w,int height,string path) {
        if(app==null)throw new ArgumentNullException("app");
        return CaptureClient(h,w,height,path,app);
    }
    static void CheckOwner(Process app,IntPtr h) {
        uint pid;
        if(app.HasExited||!IsWindowVisible(h)||GetWindowThreadProcessId(h,out pid)==0||pid!=app.Id)
            throw new Exception("Test window owner changed");
    }
    static string CaptureClient(IntPtr h,int w,int height,string path,Process app) {
        if(app!=null)CheckOwner(app,h);
        var area=Area(h);
        if(area.Width!=w||area.Height!=height)throw new Exception("Size changed: "+area);
        using(Bitmap b=new Bitmap(w,height,PixelFormat.Format24bppRgb)){
            bool ok;
            using(Graphics g=Graphics.FromImage(b)){
                IntPtr dc=g.GetHdc(); try{ok=PrintWindow(h,dc,3);} finally{g.ReleaseHdc(dc);}
            }
            string method="PrintWindow";
            if(app!=null){
                CheckOwner(app,h);
                if(Area(h).Size!=area.Size||!ok||!Valid(b))throw new Exception("Invalid test window frame");
            }
            if(!ok||!Valid(b)){
                method="CopyFromScreen";
                Tile(h,b);
            }
            b.Save(path,ImageFormat.Png);
            if(!Valid(b))throw new Exception("Empty window contents");
            return method;
        }
    }
}
