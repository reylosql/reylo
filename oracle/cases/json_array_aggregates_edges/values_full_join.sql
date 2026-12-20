select json_arrayagg(e.id) as ids, json_arrayagg(x.n) as ns from (values (1)) x(n) full join empty_items e on false
