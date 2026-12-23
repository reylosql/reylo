select json_object('size', case when grouping(kind) = 1 then 'all' else 'one' end, 'fixed', 1, 'ok', true, 'n', count(*)) as doc from payment group by kind with rollup
