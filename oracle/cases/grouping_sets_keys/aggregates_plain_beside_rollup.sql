select bool_or(cost is null) as unpriced from usage_rows group by user_id, rollup (model)
