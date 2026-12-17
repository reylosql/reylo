select jsonb_build_object('total', sum(s.price) over w, 'price', s.price) as doc from sales s window w as (order by s.id rows between $1::bigint preceding and current row)
