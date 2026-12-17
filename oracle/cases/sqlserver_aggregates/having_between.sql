select sum(total) as total, checksum_agg(customer_id) as customers, max(shipped) as last_shipped from orders having count(*) between 1 and 1000
