select json_objectagg(tag, cost) as totals from items having count(*) > 0
