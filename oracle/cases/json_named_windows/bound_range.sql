select jsonb_build_object('avg', avg(s.price) over w, 'price', s.price) as doc from sales s window w as (order by s.sold_on range between interval '1 day' preceding and current row)
