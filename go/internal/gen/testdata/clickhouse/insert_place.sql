insert into orders (id, spot, extra, either)
select {id:UInt64}, {spot:Point}, {extra:Tuple(UInt8, String)}, {either:Nullable(String)}::Variant(UInt64, String)
