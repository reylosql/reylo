select jsonb_build_object('rank', row_number() over w) as ranked, jsonb_build_object('price', s.price, 'qty', s.qty) as doc from sales s window w as (order by s.id)
