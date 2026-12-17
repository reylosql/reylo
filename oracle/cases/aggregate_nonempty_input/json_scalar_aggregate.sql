select sum(1) as total, json_build_object('total', sum(1), 'ids', json_agg(1)) as stats
