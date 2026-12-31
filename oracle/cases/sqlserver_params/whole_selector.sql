select order_id, isnull(case n when :line then discount end, price) * n as line from lines
