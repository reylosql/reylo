select json_arrayagg(i.cost order by i.id) as costs from items i
