select json_object('cost', cost, 'popular', json_objectagg(tag, case when count(*) > 1 then 1 else 0 end) over ()) as doc from items group by tag, cost
