select (select o.id, json_modify(o.meta, '$.seen', cast(1 as bit)) as meta, json_modify(o.meta, 'append $.tags', 'b') as tagged for json path, without_array_wrapper) as doc from orders o
