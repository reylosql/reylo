select p.format from orders o join payments p using (customer_id) as u where p.format is not null
