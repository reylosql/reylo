select user_id, coalesce(sum(cost), 0)::bigint as cost, bool_or(cost is null) as unpriced from usage_rows group by grouping sets ((user_id), (user_id, model))
