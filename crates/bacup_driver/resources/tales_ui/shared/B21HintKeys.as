package Shared.AS3 {
    import flash.events.EventDispatcher;

    // Tales rebinds menu keys on Fusion's Keybindings page. Every hint remembers the FO76 default it was built with
    // ("R|Xenon_X"); the menu's B21SetKeys stores the player's keys by that default and re-applies them. Augmented
    // classes cannot add statics, so the movie-wide list and keys live on the class prototype.
    public dynamic class BSButtonHintData extends EventDispatcher {
        private var B21Default:String;

        public function B21Track():void {
            B21Default = this.PCKey.toUpperCase() + "|" + this.XenonButton;
            var proto:Object = BSButtonHintData.prototype;
            if (proto.B21Hints == null) proto.B21Hints = [];
            proto.B21Hints.push(this);
            B21Apply();
        }

        public function B21Apply():void {
            var keys:Object = BSButtonHintData.prototype.B21Keys;
            var key:Array = keys == null ? null : keys[B21Default] as Array;
            if (key != null) SetButtons(key[0], key[1], key[2]);
        }
    }
}
