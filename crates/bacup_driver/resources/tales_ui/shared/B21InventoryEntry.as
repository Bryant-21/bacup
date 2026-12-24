package
{
    import flash.display.MovieClip;
    import flash.display.Sprite;
    import flash.geom.ColorTransform;
    import flash.geom.Rectangle;
    import flash.utils.getDefinitionByName;
    public class InvListEntry extends MovieClip
    {
        public function get B21TextFieldWidth():Number { return BaseTextFieldWidth; }
        public function set B21TextFieldWidth(value:Number):void { BaseTextFieldWidth = value; }
        public function B21FitBadges(data:Object, width:Number):void {
            var base:Number = BaseTextFieldWidth;
            BaseTextFieldWidth = Math.max(24, base - width);
            try { SetEntryText(data, "Shrink To Fit"); }
            catch (error:Error) {}
            BaseTextFieldWidth = base;
        }
        public function B21PaintQuest(data:Object, x:Number, y:Number, size:Number, selected:Boolean):void {
            var marker:Sprite = getChildByName("B21QuestDiamond") as Sprite;
            var show:Boolean = data != null && data.B21QuestItem === true && data.B21IsKeyring !== true;
            B21PaintLock(data,x+(show ? size+5 : 0),y,size,selected);
            if (marker == null && !show) return;
            if (marker == null) {
                marker = new Sprite();
                marker.name = "B21QuestDiamond";
                marker.mouseEnabled = false;
                addChild(marker);
            }
            marker.visible = show;
            marker.graphics.clear();
            if (!show) return;
            marker.x = x;
            marker.y = y;
            var radius:Number = size * .5;
            var inset:Number = Math.max(1, size * .09);
            var outer:Array = [0,-radius,radius,0,0,radius,-radius,0];
            var inner:Array = [0,-radius+inset,radius-inset,0,0,radius-inset,-radius+inset,0];
            marker.graphics.beginFill(selected ? 0x000000 : 0xffffff);
            for (var i:int = 0; i < 4; i++) {
                var a:int = i * 2;
                var b:int = ((i + 1) % 4) * 2;
                marker.graphics.moveTo(outer[a],outer[a+1]);
                marker.graphics.lineTo(outer[b],outer[b+1]);
                marker.graphics.lineTo(inner[b],inner[b+1]);
                marker.graphics.lineTo(inner[a],inner[a+1]);
                marker.graphics.lineTo(outer[a],outer[a+1]);
            }
            var center:Number = size * .12;
            marker.graphics.moveTo(0,-center);
            marker.graphics.lineTo(center,0);
            marker.graphics.lineTo(0,center);
            marker.graphics.lineTo(-center,0);
            marker.graphics.lineTo(0,-center);
            marker.graphics.endFill();
        }
        public function B21PaintLock(data:Object, x:Number, y:Number, size:Number, selected:Boolean):void {
            var marker:MovieClip = getChildByName("B21LockIcon") as MovieClip;
            var show:Boolean = data != null && data.B21Locked === true && data.B21IsKeyring !== true;
            if (marker == null && !show) return;
            if (marker == null) {
                try {
                    var iconClass:Class = getDefinitionByName("B21ItemLockIcon") as Class;
                    marker = new iconClass();
                } catch (error:Error) { return; }
                marker.name = "B21LockIcon";
                marker.mouseEnabled = marker.mouseChildren = false;
                addChild(marker);
            }
            marker.visible = show;
            if (!show) return;
            marker.gotoAndStop(data.equipState > 0 ? "isEquipped" : "isUnequipped");
            var bounds:Rectangle = marker.getBounds(marker);
            var scale:Number = size / Math.max(bounds.width,bounds.height);
            marker.scaleX = marker.scaleY = scale;
            marker.x = x - (bounds.x+bounds.width*.5)*scale;
            marker.y = y - (bounds.y+bounds.height*.5)*scale;
            var tint:ColorTransform = new ColorTransform();
            tint.color = selected ? 0x000000 : 0xffffff;
            marker.transform.colorTransform = tint;
        }
    }
}
