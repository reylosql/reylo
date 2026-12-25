select jsonb_build_object('kind', kind, 'none', null, 'n', count(*)) as doc from payment group by rollup (kind)
