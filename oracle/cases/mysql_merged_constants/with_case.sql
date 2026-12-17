with P as (select user_id, 1 + 1 as m from posts), p as (select user_id, id as m from posts) select u.id, x.user_id, x.m from users u left join P x on x.user_id = u.id where x.m is not null
