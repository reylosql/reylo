select jsonb_build_object('price', s.price) as doc from sales s window w as (order by s.id)
