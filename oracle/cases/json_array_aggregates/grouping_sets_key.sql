select json_arrayagg(i.bucket) as buckets, i.tag from items i group by cube (i.tag)
