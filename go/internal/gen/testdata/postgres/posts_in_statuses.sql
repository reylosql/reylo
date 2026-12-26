select id, status from posts where status = any(:statuses) order by id
