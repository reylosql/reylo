select jsonb_build_object('rank', rank() over w, 'price', s.price) as doc from sales s where s.id > $1::int window w as (order by s.sold_on + $1)
