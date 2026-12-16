select t.totals from (select json_objectagg(tag, cost) as totals from items where id > 100) t
