insert into orders (details, alt) values (cast(:details as json), convert(:alt, json))
