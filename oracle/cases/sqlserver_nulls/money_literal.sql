select coalesce(credit, $0) as credit, credit + $1 as more, id * $1.50 as scaled from customers
