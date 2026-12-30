insert into orders (user_id, code, total, ref, placed_on, price)
select r.id, 'N', 0, '', '', r.price from :prices::rows(id integer not null, price decimal(10, 2)) as r
returning user_id, cast(price as numeric) as price
