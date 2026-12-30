select (select o.id, o.total, isnull(o.code, 0x) as code, 0x0102 as mark, o.code + 0x01 as longer for json path, without_array_wrapper) as doc from orders o
