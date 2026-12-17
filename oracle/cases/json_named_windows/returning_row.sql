insert into sales (id, region, price, sold_on) values (100, 'x', 1, '2026-01-01') returning jsonb_build_object('price', price) as doc
