select case when grouping(kind) = 1 then jsonb_build_object('row', 'total', 'n', count(*)) else jsonb_build_object('row', 'kind', 'kind', kind) end as doc from payment group by rollup (kind)
