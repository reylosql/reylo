select id, json_objectagg(tag, qty) over (partition by bucket order by id) as running, json_objectagg(tag, qty) over (order by id rows between 1 preceding and 1 preceding) as previous from items
