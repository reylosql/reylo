select json_arrayagg(i.cost) as costs from items i having count(*) > 0
