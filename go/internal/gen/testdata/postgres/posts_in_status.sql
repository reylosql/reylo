select id, status from posts where status = any(:status) order by id
