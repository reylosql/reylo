select id, lag(mask) over (order by id) as was, max(enabled) over () as most, first_value(enabled) over (order by id) as first from flags
