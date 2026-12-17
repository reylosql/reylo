select store, sum(qty) as total, json_object('total', sum(qty), 'ids', json_arrayagg(id)) as o from sales group by store
