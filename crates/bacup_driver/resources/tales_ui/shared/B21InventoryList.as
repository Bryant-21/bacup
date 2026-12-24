package Shared.AS3
{
    import flash.display.MovieClip;
    import flash.events.Event;

    public class BSScrollingList extends MovieClip
    {
        public var B21Enabled:Boolean;
        public var B21Mode:uint;
        public var B21Descending:Boolean;
        public var B21Query:String;
        public var B21Columns:Boolean;
        public var B21Icons:Boolean;
        public var B21Options:String;
        public var B21LayoutEnabled:Boolean;
        // Set by hosts whose art reserves a cell for the headings: its center's height above the first row.
        public var B21HeadingCenter:Number;
        public var B21TotalsExternal:Boolean;
        public var B21DataRevision:uint;
        public var B21MetadataRevision:Number;
        private var B21Source:Array;
        private var B21Controls:B21InventoryControls;
        private var B21RestoreListIndex:Boolean;
        private var B21ProjectionPending:Boolean;
        private var B21PendingIndex:int;
        private var B21PreviousIndex:int;
        private var B21Refreshing:Boolean;
        private var B21Keyring:Object;
        private var B21KeyringOpen:Boolean;
        private var B21Keyrings:Boolean;
        public var B21ColumnPage:uint;
        private var B21SummaryRevision:uint;
        private var B21SummaryKey:String = "";
        private var B21FilteredIndices:Array = [];
        private var B21Pool:Array = [2,3,4];
        private var B21Total:Object;
        public function B21SetLabels(labels:Object):void { B21InventoryRules.setLabels(labels); }
        private function B21CancelTransfer():void {
            var host:Object = root;
            if (host != null && "B21ContainerAction" in host && host.B21ContainerAction is Function)
                host.B21ContainerAction("cancel",{});
        }
        private function B21Summarize():void {
            var query:String = B21Enabled && B21Query != null ? B21Query : "";
            var key:String = B21DataRevision+":"+B21SummaryRevision+":"+_filterer.itemFilter+":"+query;
            if (key == B21SummaryKey) return;
            B21SummaryKey = key;
            B21FilteredIndices = [];
            var source:Array = B21GetSource(), filtered:Array = [];
            for (var i:int = 0; i < source.length; ++i)
                if (_filterer.EntryMatchesFilter(source[i]) && B21InventoryRules.matches(source[i],query)) {
                    B21FilteredIndices.push(i); filtered.push(source[i]);
                }
            B21Pool = B21InventoryRules.pool(filtered);
            B21Total = B21InventoryRules.totalWeight(filtered);
            B21ColumnPage %= Math.ceil(B21Pool.length/3);
        }
        public function B21GetFilteredSourceIndices():Array { B21Summarize(); return B21FilteredIndices.concat(); }
        public function B21CategoryWeight():Object { B21Summarize(); return B21Total; }
        public function B21ColumnPages():uint { B21Summarize(); return Math.ceil(B21Pool.length/3); }
        public function B21GetColumnModes():Array { B21Summarize(); return B21Pool.slice(B21ColumnPage*3,B21ColumnPage*3+3); }
        public function B21NextColumns():void { B21ColumnPage = (B21ColumnPage+1)%B21ColumnPages(); }
        public function B21NextSort():void {
            B21Summarize();
            var modes:Array = [0,1].concat(B21Pool);
            B21Sort(uint(modes[(modes.indexOf(B21Mode)+1)%modes.length]));
        }
        public function get B21SearchEditing():Boolean { return B21Controls != null && B21Controls.editing; }

        public function B21Presentation(color:uint, search:Boolean):void
        {
            if (B21Controls == null && B21Enabled)
            {
                B21Controls = new B21InventoryControls(this);
                addChild(B21Controls);
            }
            if (B21Controls != null) B21Controls.configure(color, search);
        }

        public function B21TextInput(text:String):void { if (B21Controls != null) B21Controls.textInput(text); }
        public function B21SearchInput(action:String):void { if (B21Controls != null) B21Controls.searchInput(action); }

        public function get B21ViewIndex():int { return iSelectedIndex; }
        public function set B21ViewIndex(index:int):void { doSetSelectedIndex(index); }
        public function get B21ViewEntries():Array { return EntriesA; }

        public function B21DispatchPress(event:Event):Boolean
        {
            if (event.type == ITEM_PRESS && B21ToggleKeyring()) return true;
            return dispatchEvent(event);
        }

        public function B21ToggleKeyring():Boolean
        {
            if (!(B21Enabled || B21Keyrings) || iSelectedIndex < 0 || iSelectedIndex >= EntriesA.length ||
                EntriesA[iSelectedIndex].B21IsKeyring !== true) return false;
            B21KeyringOpen = !B21KeyringOpen;
            B21RefreshView();
            return true;
        }

        public function B21EnableKeyring(label:String):void
        {
            if (B21Keyrings && B21Keyring.label == label) return;
            B21Source = B21GetSource();
            B21Keyrings = true;
            if (B21Keyring == null) B21Keyring = {};
            B21Keyring.label = label;
            B21RefreshView();
        }

        private function B21Project():Array
        {
            if (!(B21Enabled || B21Keyrings)) return B21Source;
            if (B21Keyring == null) B21Keyring = {};
            return B21InventoryRules.project(B21Source, B21Enabled ? B21Mode : 0, B21Descending, B21Enabled ? B21Query : "",
                B21Keyring, B21KeyringOpen, uint(_filterer.itemFilter));
        }

        public function B21GetSelectedIndex():int
        {
            return B21Enabled || B21Keyrings ? B21InventoryRules.nativeIndex(EntriesA, iSelectedIndex) : iSelectedIndex;
        }

        public function B21SelectEngineIndex(index:int):void
        {
            doSetSelectedIndex(B21Enabled || B21Keyrings ? B21InventoryRules.viewIndex(EntriesA, index) : index);
        }

        public function B21ClampNativeIndex(index:int):int
        {
            if (!(B21Enabled || B21Keyrings)) return _filterer.ClampIndex(index);
            var view:int = B21InventoryRules.viewIndex(EntriesA, index);
            return B21InventoryRules.nativeIndex(EntriesA, _filterer.ClampIndex(view < 0 ? 0 : view));
        }

        public function B21GetSource():Array { return B21Source == null ? EntriesA : B21Source; }

        public function B21SetSource(source:Array):Array
        {
            if (source == null) source = [];
            B21Source = source;
            B21DataRevision++;
            return B21Project();
        }

        public function B21Reproject():void
        {
            if (!B21Refreshing) B21DataRevision++;
            if (B21Source == null || !(B21Enabled || B21Keyrings) && B21Source === EntriesA) return;
            var selected:Object = iSelectedIndex >= 0 && iSelectedIndex < EntriesA.length ? EntriesA[iSelectedIndex] : null;
            B21PreviousIndex = B21GetSelectedIndex();
            EntriesA = B21Project();
            _filterer.filterArray = EntriesA;
            B21PendingIndex = selected == null ? -1 : EntriesA.indexOf(selected);
            B21ProjectionPending = true;
            iSelectedIndex = -1;
        }

        public function B21FinishProjection():void
        {
            if (!B21ProjectionPending) return;
            B21ProjectionPending = false;
            doSetSelectedIndex(B21PendingIndex);
            if (B21PendingIndex < 0 && B21PreviousIndex >= 0) dispatchEvent(new Event(SELECTION_CHANGE, true, true));
        }

        public function B21Configure(enabled:Boolean, columns:Boolean, icons:Boolean, mode:uint, descending:Boolean):void
        {
            if (B21Enabled == enabled && B21Columns == columns && B21Icons == icons &&
                B21Mode == mode && B21Descending == descending) return;
            B21CancelTransfer();
            B21Source = B21GetSource();
            if (enabled && !B21Enabled) { B21RestoreListIndex = restoreListIndex; restoreListIndex = false; }
            if (!enabled && B21Enabled) restoreListIndex = B21RestoreListIndex;
            B21Enabled = enabled;
            if (!enabled) B21Query = "";
            B21Columns = enabled && columns;
            B21Icons = enabled && icons;
            B21Mode = mode;
            B21Descending = descending;
            B21RefreshView();
            B21Summarize();
            var column:int = B21Pool.indexOf(mode);
            if (column >= 0) B21ColumnPage = Math.floor(column/3);
        }

        public function B21RefreshView():void
        {
            ++B21SummaryRevision;
            B21Refreshing = true;
            InvalidateData();
            B21Refreshing = false;
            if (iSelectedIndex < 0 && EntriesA.length) doSetSelectedIndex(_filterer.ClampIndex(0));
        }

        public function B21Search(query:String):void
        {
            if (B21Query != query) B21CancelTransfer();
            B21Query = query;
            B21RefreshView();
        }

        public function B21Sort(mode:uint):void
        {
            B21Descending = B21Mode == mode ? !B21Descending : mode >= 2;
            B21Mode = mode;
            B21Summarize();
            var column:int = B21Pool.indexOf(mode);
            if (column >= 0) B21ColumnPage = Math.floor(column/3);
            B21RefreshView();
        }
    }
}
