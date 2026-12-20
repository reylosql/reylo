select id, jsonb_object_agg(tag, qty) over (partition by bucket order by id) as running, jsonb_object_agg(tag, qty) over (order by id rows between 1 preceding and 1 preceding) as previous from items
