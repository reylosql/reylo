-- A user's posts, to filter as the program runs.
with own as (select * from posts where user_id = :user_id)
select own.id, own.title, own.status, own.tags, own.published_at, u.role, u.name as "order"
from own
join users u on u.id = own.user_id; -- sorted by whoever asks
