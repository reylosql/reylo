select id % 20 as g, max(id) filter (where priority) as last from tickets group by 1 having max(id) filter (where priority) > 0
