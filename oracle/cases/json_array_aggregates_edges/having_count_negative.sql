select json_arrayagg(i.qty) as qs from items i where i.id < 0 having count(*) > -1
