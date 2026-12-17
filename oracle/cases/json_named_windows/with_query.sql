with d as (select jsonb_build_object('rank', rank() over w, 'price', s.price) as doc from sales s window w as (order by s.id)) select d.doc from d
