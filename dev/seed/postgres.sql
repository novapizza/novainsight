-- Same shop as the design canvas. Rebuilt from scratch on every seed.
\set ON_ERROR_STOP on
set client_min_messages = warning;
create extension if not exists pg_stat_statements;
begin;
drop table if exists shipments, refunds, order_items, orders, products, customers;
create table customers (id bigint primary key, name text not null, city text not null, joined date not null);
create table products (id bigint primary key, name text not null, price numeric(10,2) not null);
create table orders (id bigint primary key, customer_id bigint not null references customers, status text not null, total numeric(10,2) not null default 0, placed_at timestamptz not null);
create table order_items (order_id bigint not null references orders, line int not null, product_id bigint not null references products, quantity int not null, primary key (order_id, line));
create table refunds (id bigint primary key, order_id bigint not null references orders, reason text not null);
insert into customers select i, (array['Mai','Jonas','Ines','Theo','Linnea','Omar','Sofia','Kenji'])[1+i%8]||' '||(array['Tran','Weber','Duarte','Laurent','Berg','Haddad','Rossi'])[1+i%7], (array['Hanoi','Berlin','Lisbon','Lyon','Oslo'])[1+i%5], date '2021-01-01'+(i%2000) from generate_series(1,48000) i;
insert into products select i, (array['Da Lat honey process','Ceramic dripper','Kenya AA','Gift box','Filter papers'])[1+i%5]||' '||i, 5+(i*37%4500)/100.0 from generate_series(1,1200) i;
insert into orders select i, 1+(i*7919)%48000, (array['paid','packed','shipped','shipped','shipped','refunded'])[1+i%6], 0, now()-((212000-i)||' minutes')::interval from generate_series(1,212000) i;
insert into order_items select o, l, 1+(o*31+l*17)%1200, 1+(o+l)%3 from generate_series(1,212000) o, lateral generate_series(1,1+o%4) l;
update orders o set total=t.total from (select order_id, sum(quantity*price) total from order_items join products p on p.id=product_id group by 1) t where t.order_id=o.id;
insert into refunds select row_number() over (order by id), id, (array['Damaged','Late','Changed mind'])[1+id%3] from orders where status='refunded' order by id limit 3100;
create index on orders (customer_id); create index on orders (placed_at); create index on order_items (product_id);
-- For Doctor to find: a foreign key without an index (shipments.order_id), an index nobody reads and one that exists twice.
create table shipments (id bigint primary key, order_id bigint not null references orders, carrier text not null, tracking text not null, shipped_at timestamptz not null);
insert into shipments select i, i, (array['DHL','GHN','PostNord'])[1+i%3], md5(i::text), now()-((212000-i)||' minutes')::interval from generate_series(1,150000) i;
create index shipments_tracking on shipments (tracking);
create index orders_by_customer on orders (customer_id);
commit;
analyze;
