select jsonb_object_agg(tag, cost) as totals from empty_items group by grouping sets ((bucket), ())
