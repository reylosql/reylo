select json_arrayagg($1::int) as vs, json_arrayagg($2::text null on null) as ws from items i
