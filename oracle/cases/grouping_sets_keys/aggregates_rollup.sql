select coalesce(sum(cost), 0)::bigint as cost, bool_or(cost is null) as unpriced from usage_rows group by rollup (user_id)
