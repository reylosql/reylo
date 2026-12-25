select id from bands where owner = :owner and span = row(1, null)::span;
