select user_id, json_object('n', count(*), 'totals', coalesce(by_title, json_object())) as doc from totals group by user_id, by_title with rollup
