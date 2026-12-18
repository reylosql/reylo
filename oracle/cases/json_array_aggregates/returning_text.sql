select json_arrayagg(i.cost returning text) as costs from items i
