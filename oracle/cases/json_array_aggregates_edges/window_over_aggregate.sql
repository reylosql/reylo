select i.bucket, json_arrayagg(max(i.qty)) over (order by i.bucket) as maxes, json_arrayagg(max(i.qty) null on null) over (order by i.bucket) as with_nulls from items i group by i.bucket
