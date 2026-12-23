with live as (select id, tenant, email from members where deleted_at is null) select id from live where tenant = 1 and email = 'x'
