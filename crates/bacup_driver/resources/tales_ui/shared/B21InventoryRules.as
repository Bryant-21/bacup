package
{
    public class B21InventoryRules
    {
        private static var sortMode:uint;
        private static var sortDescending:Boolean;
        private static const FIELDS:Array = [null,null,"B21Weight","B21Value",null,"B21Count","B21StackWeight",
            "B21Damage","B21DPS","B21Armor","B21FireRate","B21Range","B21Accuracy","B21Health","B21Rads"];
        private static const LABELS:Array = ["Game","Name","WT","VAL","V/W","QTY","SWT","DMG","DPS","ARM","ROF","RNG","ACC","HP","RAD"];
        private static const LABEL_KEYS:Array = ["game","name","weight","value","ratio","count","stackWeight","damage","dps","armor","fireRate","range","accuracy","health","rads"];
        public static var labels:Object = {};
        public static var labelRevision:uint;
        public static function setLabels(value:Object):void {
            if (value == null) return;
            for (var key:String in value) if (value[key] is String && labels[key] != value[key]) {
                labels[key] = value[key]; ++labelRevision;
            }
        }
        public static function label(key:String, fallback:String):String { return labels[key] is String ? labels[key] : fallback; }
        public static function columnLabel(mode:uint):String { return label(LABEL_KEYS[mode],LABELS[mode]); }
        public static function decimals(mode:uint):uint { return mode == 2 || mode == 6 ? 2 : mode == 4 || mode == 8 ? 1 : 0; }
        public static function matches(entry:Object, query:String):Boolean {
            var name:String = String(entry.text == null ? entry.name : entry.text).toLowerCase();
            for each (var word:String in (query == null ? "" : query.toLowerCase()).split(" "))
                if (word.length && name.indexOf(word) < 0) return false;
            return true;
        }
        public static function pool(source:Array):Array {
            var modes:Array = [2,3,4];
            for (var mode:uint = 5; mode < FIELDS.length; ++mode)
                for each (var entry:Object in source) if (key(entry,mode) != null) { modes.push(mode); break; }
            return modes;
        }
        public static function totalWeight(source:Array):Object {
            var total:Number = 0;
            for each (var entry:Object in source) {
                var weight:Object = key(entry,2), count:Object = key(entry,5);
                if (weight == null || count == null) return null;
                total += Number(weight)*Number(count);
            }
            return isFinite(total) ? total : null;
        }
        public static function project(source:Array, mode:uint, descending:Boolean, query:String,
            keyring:Object = null, expanded:Boolean = false, filter:uint = 0):Array
        {
            var result:Array = [];
            for (var i:int = 0; i < source.length; i++)
            {
                var entry:Object = source[i];
                entry.B21OriginalIndex = i;
                if (matches(entry,query)) result.push(entry);
            }
            if (mode != 0)
            {
                sortMode = mode;
                sortDescending = descending;
                result.sort(compare);
            }
            if (keyring == null) return result;
            var keys:Array = [];
            var flags:uint = 0;
            var count:int = 0;
            for each (var keyEntry:Object in result)
                if (keyEntry.B21IsKey === true && (filter == 0 || (uint(keyEntry.filterFlag) & filter) != 0))
                {
                    keys.push(keyEntry);
                    flags |= uint(keyEntry.filterFlag);
                    count += int(keyEntry.count);
                }
            if (!keys.length) return result;
            keyring.text = (expanded ? "[-] " : "[+] ") + (keyring.label == null ? "Keyring" : String(keyring.label));
            keyring.count = count;
            keyring.filterFlag = flags;
            keyring.B21OriginalIndex = -1;
            keyring.B21IsKeyring = true;
            keyring.B21IconType = keys[0].B21IconType;
            keyring.B21Weight = keyring.B21Value = keyring.B21Count = keyring.B21StackWeight = 0;
            keyring.isQuestItem = true;
            var grouped:Array = [];
            for each (var member:Object in result)
            {
                if (keys.indexOf(member) < 0) grouped.push(member);
                else if (member === keys[0])
                {
                    grouped.push(keyring);
                    if (expanded) for each (var child:Object in keys) grouped.push(child);
                }
            }
            return grouped;
        }

        private static function compare(a:Object, b:Object):Number
        {
            var left:Object = key(a, sortMode);
            var right:Object = key(b, sortMode);
            // Missing values stay last in either direction; zero-weight value is unbounded.
            var missingA:Boolean = left == null;
            var missingB:Boolean = right == null;
            if (missingA != missingB) return missingA ? 1 : -1;
            var difference:Number = left < right ? -1 : left > right ? 1 : 0;
            if (difference != 0) return sortDescending ? -difference : difference;
            return int(a.B21OriginalIndex) - int(b.B21OriginalIndex);
        }

        public static function key(entry:Object, mode:uint):Object
        {
            if (mode == 1) return String(entry.text == null ? entry.name : entry.text).toLowerCase();
            if (mode >= FIELDS.length || mode < 2 || entry.B21IsKeyring === true) return null;
            var weight:Number = entry.B21Weight === undefined ? NaN : Number(entry.B21Weight);
            var value:Number = entry.B21Value === undefined ? NaN : Number(entry.B21Value);
            if (mode == 4) {
                if (!isFinite(weight) || weight < 0 || !isFinite(value) || value < 0) return null;
                return weight == 0 ? (value > 0 ? Number.POSITIVE_INFINITY : 0) : value / weight;
            }
            var raw:Object = entry[FIELDS[mode]];
            if (mode == 5 && raw === undefined) raw = entry.count;
            if (mode == 6 && raw === undefined) {
                var count:Object = key(entry,5);
                raw = count == null || !isFinite(weight) || weight < 0 ? -1 : weight*Number(count);
            }
            var numeric:Number = raw === undefined || raw === null ? NaN : Number(raw);
            return !isFinite(numeric) || numeric < 0 ? null : numeric;
        }

        public static function nativeIndex(view:Array, index:int):int
        {
            return index < 0 || index >= view.length ? -1 : int(view[index].B21OriginalIndex);
        }

        public static function viewIndex(view:Array, index:int):int
        {
            for (var i:int = 0; i < view.length; i++)
                if (int(view[i].B21OriginalIndex) == index) return i;
            return -1;
        }

        public static function number(value:Object, decimals:uint = 0):String
        {
            if (value == null || isNaN(Number(value))) return "--";
            if (Number(value) == Number.POSITIVE_INFINITY) return "--";
            var result:String = Number(value).toFixed(decimals);
            while (result.indexOf(".") >= 0 && result.charAt(result.length - 1) == "0") result = result.substr(0, result.length - 1);
            if (result.charAt(result.length - 1) == ".") result = result.substr(0, result.length - 1);
            return result;
        }
    }
}
