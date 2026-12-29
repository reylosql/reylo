insert into invoices :invoices::rows(id bigint not null, total decimal(20, 2) not null, discount decimal(20, 2), due date not null, sent_at datetime(6) not null, seen_at timestamp(6) not null)
