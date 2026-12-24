package LegendaryPerksMenu_fla {
    import flash.display.MovieClip;
    import flash.events.Event;
    import flash.filters.ColorMatrixFilter;
    import flash.geom.Point;
    import Shared.AS3.Data.BSUIDataManager;
    import Shared.AS3.Data.BSUIEventDispatcherBackend;
    import Shared.AS3.Events.CustomEvent;

    public dynamic class MainTimeline extends MovieClip {
        public var LegendaryPerksMenu_mc:LegendaryPerksMenu;
        public var BGSCodeObj:Object = new Object();
        private var connected:Boolean = false;

        public function MainTimeline() {
            super();
        }

        public static function B21CopyCard(card:Object):Object {
            var copy:Object = new Object();
            for (var key:String in card) {
                copy[key] = card[key];
            }
            return copy;
        }

        public function B21SetData(payload:Object, gamepad:Boolean):void {
            if (!connected) {
                connected = true;
                // GFx needs a filtered ancestor to clip FO76's red list mask, as in the status HUD.
                LegendaryPerksMenu_mc.ConfirmModal_mc.ButtonList_mc.filters =
                    [new ColorMatrixFilter([254/255,0,0,0,0,0,254/255,0,0,0,0,0,254/255,0,0,0,0,0,1,0])];
                root.transform.perspectiveProjection.fieldOfView = 122.353662;
                root.transform.perspectiveProjection.projectionCenter = new Point(960, 540);
                var backend:BSUIEventDispatcherBackend = new BSUIEventDispatcherBackend();
                backend.DispatchEventToGame = B21Event;
                BSUIDataManager.InitDataManager(backend);
                var screen:Object = new Object();
                screen.ScreenWidth = 1920;
                screen.ScreenHeight = 1080;
                B21Publish("ScreenResolutionData", screen);
                var character:Object = new Object();
                character.playerRace = 1;
                B21Publish("CharacterInfoData", character);
                var colors:Object = new Object();
                colors.hue = 0;
                colors.saturation = 0;
                colors.value = 0;
                colors.contrast = 0;
                B21Publish("HUDColors", colors);
            }
            if (payload.playerRace != undefined) {
                var race:Object = new Object();
                race.playerRace = payload.playerRace;
                B21Publish("CharacterInfoData", race);
            }
            this.LegendaryPerksMenu_mc.SetPlatform(gamepad ? 1 : 0, false, 0, 0);
            B21Publish("LegendaryPerksMenuData", payload);
        }

        // Tales sends the card's real race restriction only to bridges that publish playerRace.
        public function B21RaceAware():Boolean {
            return true;
        }

        public function B21Publish(providerName:String, payload:Object):void {
            var provider:Object = BSUIDataManager.GetDataFromClient(providerName);
            for (var key:String in payload) {
                provider.data[key] = payload[key];
            }
            provider.SetReady(false);
            provider.DispatchChange();
        }

        public function B21Event(event:Event):void {
            if (this.BGSCodeObj == null) return;
            var payload:Object = event is CustomEvent ? CustomEvent(event).params : new Object();
            this.BGSCodeObj.LegendaryEvent(event.type, payload);
        }

        public function ProcessUserEvent(eventName:String, pressed:Boolean):Boolean {
            return this.LegendaryPerksMenu_mc.ProcessUserEvent(eventName, pressed);
        }

        public function SetPlatform(platform:uint, unused:Boolean):void {
            this.LegendaryPerksMenu_mc.SetPlatform(platform, false, 0, 0);
        }
    }
}
