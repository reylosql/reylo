select * from add_item(lower(:sku), abs(:qty::int4))
