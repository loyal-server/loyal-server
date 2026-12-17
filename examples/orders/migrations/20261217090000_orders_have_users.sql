-- Orders from before have none.
ALTER TABLE orders ADD COLUMN user_id TEXT;
CREATE INDEX orders_by_user ON orders (user_id);
