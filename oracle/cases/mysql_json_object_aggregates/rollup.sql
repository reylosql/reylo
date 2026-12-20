select bucket, json_objectagg(tag, cost) as totals from items group by bucket with rollup
