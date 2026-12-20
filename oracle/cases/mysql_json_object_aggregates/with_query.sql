with t as (select bucket, json_objectagg(tag, cost) as totals from items group by bucket) select bucket, totals, json_object('b', bucket, 't', totals) as j from t
