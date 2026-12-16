select u.id, é from users u left join (select id as i, 1 + 1 as É from users) p on p.i = u.id + 100 where é is not null
