select post_id from tags where (post_id, tag) = (select id, title from posts where id = :post)
