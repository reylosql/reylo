select c.id, (select max(v) as m from (values (c.a), (c.b)) t (v) for json path, without_array_wrapper) as doc from customers c
