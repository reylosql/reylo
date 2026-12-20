select json_arrayagg(t.totals) as all_totals from (select json_objectagg(tag, cost) as totals from items group by bucket) t
