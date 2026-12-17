select case when s.qty > 0 then jsonb_build_object('rank', rank() over w, 'price', s.price) end as doc from sales s window w as (order by s.id)
