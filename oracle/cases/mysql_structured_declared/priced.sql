select r.price, r.whole, r.at from :rows::rows(price decimal(12, 2) not null, whole numeric not null, at datetime(3) not null) as r where r.price > :least::decimal(5, 1)
