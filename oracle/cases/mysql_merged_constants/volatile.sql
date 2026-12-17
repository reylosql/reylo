select x.id, x.v from (select id, if(rand() < 0.5, id, null) as v from users) x where x.v is not null
