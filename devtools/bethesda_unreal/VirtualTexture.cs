using CUE4Parse.UE4.Assets.Exports.Texture;
using CUE4Parse.Utils;
using AssetRipper.TextureDecoder.Bc;
using AssetRipper.TextureDecoder.Rgb.Formats;
using System.IO.Compression;

internal static class VirtualTexture
{
    /// <summary>Tiles across and down a UDIM sheet; a UV unit covers one tile of it.</summary>
    internal static uint[] UdimTiles(UTexture2D texture) =>
        texture.PlatformData.VTData is { } vt ? [Math.Max(vt.WidthInBlocks, 1), Math.Max(vt.HeightInBlocks, 1)] : [1, 1];

    internal static byte[] ReadTopMip(UTexture2D texture, out int width, out int height, bool decode = true)
    {
        var vt = texture.PlatformData.VTData ?? throw new NotSupportedException("No virtual texture data");
        if (vt.IsLegacyData() || vt.NumLayers != 1 || vt.NumMips == 0 || vt.TileSize == 0
            || vt.Width == 0 || vt.Height == 0 || vt.Width > 8192 || vt.Height > 8192)
            throw new NotSupportedException("Virtual texture requires one complete UE5 layer, at most 8192 pixels per axis");
        var tiles = vt.GetTileOffsetData(0);
        if (tiles.Width != (vt.Width + vt.TileSize - 1) / vt.TileSize || tiles.Height != (vt.Height + vt.TileSize - 1) / vt.TileSize
            || tiles.MaxAddress > 65536)
            throw new NotSupportedException("Virtual texture top-mip tile grid does not match its dimensions");
        var blockBytes = vt.LayerTypes[0].ToString() switch {
            "PF_DXT1" => 8,
            "PF_DXT5" or "PF_BC5" or "PF_BC7" => 16,
            var format => throw new NotSupportedException("Virtual texture block format: " + format)
        };
        var physicalSize = checked((int)vt.GetPhysicalTileSize());
        if (physicalSize > 1024 || vt.TileBorderSize > vt.TileSize)
            throw new NotSupportedException("Virtual texture physical tile dimensions are unsupported");
        var blocks = checked((vt.GetPhysicalTileSize() + 3) / 4);
        var tileBytes = checked((ulong)blocks * blocks * (uint)blockBytes);
        width = checked((int)vt.Width);
        height = checked((int)vt.Height);
        var jobs = new List<(byte[] Payload, int Offset, bool Zipped, int Mip, int TileX, int TileY)>();
        for (uint address = 0; address < tiles.MaxAddress; address++)
        {
            if (!vt.IsValidAddress(0, address)) continue;
            // UE5 cooks no tile where the parent mip already carries its detail; the sampler falls back to the parent, so do the same.
            var mip = 0;
            while (vt.GetTileOffsetData(mip).GetTileOffset(address >> (2 * mip)) == uint.MaxValue)
                if (++mip >= vt.NumMips) throw new InvalidDataException("Virtual texture tile is unpopulated in every mip");
            var (chunk, offset, _) = vt.GetTileData(mip, address >> (2 * mip), 0);
            if ((uint)chunk >= vt.Chunks.Length)
                throw new InvalidDataException("Virtual texture chunk index is out of bounds");
            var data = vt.Chunks[chunk];
            var codec = data.CodecType[0].ToString();
            if (codec is not ("RawGPU" or "ZippedGPU"))
                throw new NotSupportedException("Virtual texture codec requires checked decoding: " + data.CodecType[0]);
            if (!decode) { jobs.Add(([], 0, false, mip, 0, 0)); continue; }
            if (data.BulkData.Data is not byte[] payload || offset >= payload.Length)
                throw new InvalidDataException("Virtual texture tile exceeds its bulk-data payload");
            if (codec == "RawGPU" && (ulong)offset + tileBytes > (ulong)payload.Length)
                throw new InvalidDataException("Truncated virtual texture blocks");
            jobs.Add((payload, checked((int)offset), codec == "ZippedGPU", mip,
                (int)MathUtils.ReverseMortonCode2(address), (int)MathUtils.ReverseMortonCode2(address >> 1)));
        }
        if ((ulong)jobs.Count != (ulong)tiles.Width * tiles.Height)
            throw new InvalidDataException("Virtual texture top mip has missing tiles");
        if (!decode) return [];
        var output = new byte[checked(width * height * 4)];
        var layerFormat = vt.LayerTypes[0].ToString();
        var border = checked((int)vt.TileBorderSize);
        var tileSize = checked((int)vt.TileSize);
        var (outputWidth, outputHeight) = (width, height);
        // An 8K top mip is thousands of independent tiles; decoding them serially left one asset dominating a whole export run.
        try
        {
            Parallel.ForEach(jobs, job =>
            {
                byte[] tile;
                if (!job.Zipped) tile = job.Payload.AsSpan(job.Offset, checked((int)tileBytes)).ToArray();
                else
                {
                    using var stream = new MemoryStream(job.Payload, job.Offset, job.Payload.Length - job.Offset);
                    using var compressed = new ZLibStream(stream, CompressionMode.Decompress);
                    tile = new byte[checked((int)tileBytes)];
                    compressed.ReadExactly(tile);
                    if (compressed.ReadByte() != -1) throw new InvalidDataException("Virtual texture tile expands beyond its declared dimensions");
                }
                var pixels = DecodeBlocks(tile, layerFormat, physicalSize);
                if (job.Mip > 0) pixels = UpsampleParent(pixels, physicalSize, border, tileSize, job.Mip, job.TileX, job.TileY);
                CopyTile(pixels, physicalSize, border, output, outputWidth, outputHeight, checked(job.TileX * tileSize), checked(job.TileY * tileSize));
            });
        }
        catch (AggregateException error) { throw error.InnerExceptions[0]; }
        return output;
    }

    internal static byte[] UpsampleParent(byte[] parent, int size, int border, int tileSize, int levels, int tileX, int tileY)
    {
        if (levels <= 0 || levels > 16 || tileSize + 2 * border != size || parent.Length != checked(size * size * 4))
            throw new InvalidDataException("Invalid virtual texture parent tile geometry");
        var child = new byte[parent.Length];
        var mask = (1 << levels) - 1;
        for (var v = 0; v < tileSize; v++)
            for (var u = 0; u < tileSize; u++)
            {
                var px = border + (((tileX & mask) * tileSize + u) >> levels);
                var py = border + (((tileY & mask) * tileSize + v) >> levels);
                parent.AsSpan((py * size + px) * 4, 4).CopyTo(child.AsSpan(((v + border) * size + u + border) * 4));
            }
        return child;
    }

    internal static void CopyTile(byte[] pixels, int size, int border, byte[] output, int width, int height, int x, int y)
    {
        if (size <= 0 || border < 0 || (long)border * 2 >= size || width <= 0 || height <= 0
            || x < 0 || y < 0 || x >= width || y >= height
            || pixels.Length != checked(size * size * 4) || output.Length != checked(width * height * 4))
            throw new InvalidDataException("Invalid virtual texture tile geometry");
        var copyWidth = Math.Min(size - 2 * border, width - x);
        var copyHeight = Math.Min(size - 2 * border, height - y);
        for (var row = 0; row < copyHeight; row++)
            pixels.AsSpan(((row + border) * size + border) * 4, copyWidth * 4)
                .CopyTo(output.AsSpan(((y + row) * width + x) * 4));
    }

    internal static byte[] DecodeBlocks(byte[] bytes, string format, int size)
    {
        if (size <= 0 || size > 1024) throw new InvalidDataException("Invalid virtual texture block dimensions");
        var stride = format switch {
            "PF_DXT1" => 8,
            "PF_DXT5" or "PF_BC5" or "PF_BC7" => 16,
            _ => throw new NotSupportedException("Virtual texture block format: " + format)
        };
        if (bytes.Length != checked(((size + 3) / 4) * ((size + 3) / 4) * stride))
            throw new InvalidDataException("Virtual texture block payload size mismatch");
        byte[] pixels;
        var consumed = format switch {
            "PF_DXT1" => Bc1.Decompress<ColorBGRA<byte>, byte>(bytes, size, size, out pixels),
            "PF_DXT5" => Bc3.Decompress<ColorBGRA<byte>, byte>(bytes, size, size, out pixels),
            "PF_BC5" => Bc5.Decompress<ColorBGRA<byte>, byte>(bytes, size, size, out pixels),
            "PF_BC7" => Bc7.Decompress<ColorBGRA<byte>, byte>(bytes, size, size, out pixels),
            _ => throw new NotSupportedException("Virtual texture block format: " + format)
        };
        if (consumed != bytes.Length || pixels.Length != checked(size * size * 4))
            throw new InvalidDataException("Virtual texture block decoder did not consume the complete tile");
        return pixels;
    }
}
