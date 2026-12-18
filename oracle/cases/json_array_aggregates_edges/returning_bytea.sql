select json_arrayagg(i.qty returning bytea) as qs from items i
