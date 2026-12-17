select sum(total) as total, avg(total) as average, min(placed) as first, max(status) as last_status, string_agg(status, ',') as statuses, max(shipped) as last_shipped from orders having count(*) > 0
