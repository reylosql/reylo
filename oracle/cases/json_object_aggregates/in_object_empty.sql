select jsonb_build_object('n', count(*), 'totals', jsonb_object_agg(tag, cost)) as summary from empty_items
