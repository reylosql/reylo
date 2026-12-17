select json_object('range', json_object('low', min(qty), 'high', max(qty)), 'ids', json_arrayagg(json_object('id', id, 'amt', amt))) as o from sales group by store
