select i.bucket, json_arrayagg(i.cost) as costs from items i group by rollup (i.bucket)
