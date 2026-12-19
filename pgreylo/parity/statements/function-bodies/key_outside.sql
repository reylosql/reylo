select id, body from fbp_comments_for(:p::int8) where id = :id::int8
