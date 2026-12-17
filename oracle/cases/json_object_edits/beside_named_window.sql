select jsonb_build_object('rank', row_number() over w) - 'unused' as edited, jsonb_build_object('cost', a.cost) as doc from amounts a window w as (order by a.id)
