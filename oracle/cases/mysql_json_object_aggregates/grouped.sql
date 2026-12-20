select bucket, json_objectagg(tag, cost) as totals, json_objectagg(id, qty) as quantities from items group by bucket
