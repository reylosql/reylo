select r.price, :least::numeric as least from :rows::rows(price numeric not null) as r where r.price > :least::numeric
