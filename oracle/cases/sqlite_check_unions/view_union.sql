select state from (select state from open_orders union all select plan from orders)
