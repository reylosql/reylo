select jsonb_build_object('edited', case when a.ok then jsonb_build_object('rank', row_number() over w) - 'x' end, 'cost', a.cost) as doc from amounts a window w as (order by a.id)
