select i.bucket, json_arrayagg(i.cost order by i.id) as costs, json_arrayagg(i.note) as notes from items i group by i.bucket
