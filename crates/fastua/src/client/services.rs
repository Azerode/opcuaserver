//! Service calls (Read, Write, Browse, history, subscriptions) and the
//! parsing of their responses.

use super::{invalid, service_result, skip_response_header, Client};
use crate::codec::{Reader, Writer};
use crate::types::{ids, DataValue, NodeId, QualifiedName, Variant};
use std::io;
pub(super) fn parse_browse_results(body: &[u8]) -> io::Result<(u32, Option<Vec<u8>>, Vec<NodeId>)> {
    let bad = || invalid("bad browse result");
    let mut r = Reader::new(body);
    skip_response_header(&mut r).map_err(|_| bad())?;
    let n = r.i32().map_err(|_| bad())?;
    if n != 1 {
        return Err(bad());
    }
    let st = r.u32().map_err(|_| bad())?;
    let cp = r.bytes().map_err(|_| bad())?.map(<[u8]>::to_vec);
    let refs = r
        .array(1, |r| {
            r.node_id()?;
            r.bool()?;
            let id = r.expanded_node_id()?.node_id;
            r.qualified_name()?;
            r.localized_text()?;
            r.i32()?;
            r.expanded_node_id()?;
            Ok(id)
        })
        .map_err(|_| bad())?;
    Ok((st, cp, refs))
}

/// One HistoryUpdate result: (status, operation results).
pub type UpdateResult = (u32, Vec<u32>);

/// One node's HistoryRead result.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryResult {
    pub status: u32,
    pub continuation_point: Option<Vec<u8>>,
    /// Encoding id of the HistoryData / HistoryModifiedData (0 = none).
    pub type_id: u32,
    pub values: Vec<DataValue>,
    /// (modification time, HistoryUpdateType, user name).
    pub modifications: Vec<(i64, u32, String)>,
    /// HistoryEvent: the selected fields of each event.
    pub events: Vec<Vec<Variant>>,
}

impl HistoryResult {
    /// One HistoryReadResult: status, continuation point, and the
    /// HistoryData, HistoryModifiedData or HistoryEvent it carries.
    fn decode(r: &mut Reader) -> crate::codec::DResult<HistoryResult> {
        let status = r.u32()?;
        let continuation_point = r.bytes()?.map(|b| b.to_vec());
        let (type_id, _, data) = r.extension_object_raw()?;
        let mut d = Reader::new(data);
        let type_id = type_id.as_ns0().unwrap_or(0);
        let mut result = HistoryResult {
            status,
            continuation_point,
            type_id,
            values: Vec::new(),
            modifications: Vec::new(),
            events: Vec::new(),
        };
        match type_id {
            0 => {}
            ids::HISTORY_EVENT_ENCODING => result.events = d.array(4, |r| r.array(1, |r| r.variant()))?,
            _ => {
                result.values = d.array(1, |r| r.data_value())?;
                if type_id == ids::HISTORY_MODIFIED_DATA_ENCODING {
                    result.modifications = d.array(16, |r| {
                        Ok((r.i64()?, r.u32()?, r.string_owned()?.map(String::from).unwrap_or_default()))
                    })?;
                }
            }
        }
        Ok(result)
    }
}

/// A monitored item to create (see [`Client::monitor`]).
#[derive(Clone, Debug)]
pub struct MonitorSpec {
    pub node: NodeId,
    pub attribute: u32,
    pub mode: u32,
    pub handle: u32,
    pub sampling_ms: f64,
    pub queue_size: u32,
    pub discard_oldest: bool,
    /// DataChangeFilter (trigger, deadband type, deadband value).
    pub filter: Option<(u32, u32, f64)>,
    /// EventFilter select clauses (BaseEventType field names).
    pub event_select: Option<Vec<String>>,
    /// EventFilter where clause: (operator, operands) elements.
    pub event_where: Vec<(u32, Vec<FilterOperand>)>,
    /// NumericRange of the monitored value (`None` = whole value).
    pub index_range: Option<String>,
    /// AggregateFilter: (start time, aggregate function id, processing
    /// interval in ms), server default configuration.
    pub aggregate: Option<(i64, u32, f64)>,
}

/// Operand of a where clause element.
#[derive(Clone, Debug)]
pub enum FilterOperand {
    Element(u32),
    Literal(Variant),
    /// A BaseEventType field, by browse name.
    Field(String),
}

/// A field by browse path ("Severity", "ActiveState/Id") of BaseEventType,
/// or of another type given as "<ns0 id>:<path>" ("2782:ClientUserId");
/// "ConditionId" is the NodeId attribute of ConditionType (Part 9 §5.5.2).
pub(super) fn write_simple_operand(w: &mut Writer, name: &str) {
    use crate::events::types::{BASE_EVENT_TYPE, CONDITION_TYPE};
    if name == "ConditionId" {
        w.node_id(&NodeId::ns0(CONDITION_TYPE));
        w.i32(0);
        w.u32(1);
        w.str(None);
        return;
    }
    let (ty, name) = match name.split_once(':').and_then(|(t, n)| Some((t.parse().ok()?, n))) {
        Some((t, n)) => (t, n),
        None => (BASE_EVENT_TYPE, name),
    };
    w.node_id(&NodeId::ns0(ty));
    w.i32(name.split('/').count() as i32);
    for part in name.split('/') {
        w.qualified_name(&QualifiedName { ns: 0, name: part.into() });
    }
    w.u32(13);
    w.str(None);
}

impl MonitorSpec {
    /// Encodes one MonitoredItemCreateRequest.
    fn write_request(&self, w: &mut Writer) {
        w.node_id(&self.node);
        w.u32(self.attribute);
        w.str(self.index_range.as_deref());
        w.u16(0);
        w.str(None);
        w.u32(self.mode);
        w.u32(self.handle);
        w.f64(self.sampling_ms);
        self.write_filter(w);
        w.u32(self.queue_size);
        w.bool(self.discard_oldest);
    }

    /// Encodes the item's filter: event filter, aggregate filter, data change filter or none.
    fn write_filter(&self, w: &mut Writer) {
        if self.event_select.is_some() {
            return self.write_event_filter(w);
        }
        if let Some((start, agg, interval)) = self.aggregate {
            let at = w.begin_extension_object(ids::AGGREGATE_FILTER_ENCODING);
            w.i64(start);
            w.node_id(&NodeId::ns0(agg));
            w.f64(interval);
            crate::aggregates::Config::default().encode(w);
            w.end_extension_object(at);
            return;
        }
        match self.filter {
            None => w.null_extension_object(),
            Some((trigger, db_type, db)) => {
                let at = w.begin_extension_object(ids::DATA_CHANGE_FILTER_ENCODING);
                w.u32(trigger);
                w.u32(db_type);
                w.f64(db);
                w.end_extension_object(at);
            }
        }
    }

    /// Value attribute in Reporting mode, fastest sampling, queue of one.
    pub fn value(node: NodeId, handle: u32) -> MonitorSpec {
        MonitorSpec {
            node,
            attribute: 13,
            mode: 2,
            handle,
            sampling_ms: 0.0,
            queue_size: 1,
            discard_oldest: true,
            filter: None,
            event_select: None,
            event_where: Vec::new(),
            index_range: None,
            aggregate: None,
        }
    }

    /// Events of `node` (an event notifier) with the given fields.
    pub fn events(node: NodeId, handle: u32, fields: &[&str]) -> MonitorSpec {
        MonitorSpec {
            attribute: 12,
            queue_size: 0,
            event_select: Some(fields.iter().map(|f| f.to_string()).collect()),
            ..MonitorSpec::value(node, handle)
        }
    }

    /// An encoded ReadEventDetails (for [`Client::history_read`]) selecting
    /// the `event_select` fields of the events matching `event_where`.
    pub fn read_event_details(&self, max: u32, start: i64, end: i64) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut w = Writer::new(&mut buf);
        w.u32(max);
        w.i64(start);
        w.i64(end);
        // An EventFilter field, encoded in place.
        self.write_event_filter_body(&mut w);
        buf
    }

    pub(super) fn write_event_filter(&self, w: &mut Writer) {
        let at = w.begin_extension_object(ids::EVENT_FILTER_ENCODING);
        self.write_event_filter_body(w);
        w.end_extension_object(at);
    }

    pub(super) fn write_event_filter_body(&self, w: &mut Writer) {
        let select = self.event_select.as_deref().unwrap_or(&[]);
        w.i32(select.len() as i32);
        for f in select {
            write_simple_operand(w, f);
        }
        w.i32(self.event_where.len() as i32);
        for (op, operands) in &self.event_where {
            w.u32(*op);
            w.i32(operands.len() as i32);
            for o in operands {
                let x = match o {
                    FilterOperand::Element(i) => {
                        let x = w.begin_extension_object(crate::events::ELEMENT_OPERAND);
                        w.u32(*i);
                        x
                    }
                    FilterOperand::Literal(v) => {
                        let x = w.begin_extension_object(crate::events::LITERAL_OPERAND);
                        w.variant(v);
                        x
                    }
                    FilterOperand::Field(name) => {
                        let x = w.begin_extension_object(crate::events::SIMPLE_ATTRIBUTE_OPERAND);
                        write_simple_operand(w, name);
                        x
                    }
                };
                w.end_extension_object(x);
            }
        }
    }
}

/// A NotificationMessage.
#[derive(Clone, Debug, Default)]
pub struct Message {
    pub seq: u32,
    pub publish_time: i64,
    /// DataChangeNotification items: (client handle, value).
    pub data: Vec<(u32, DataValue)>,
    /// StatusChangeNotification code.
    pub status_change: Option<u32>,
    /// EventNotificationList: (client handle, selected fields).
    pub events: Vec<(u32, Vec<Variant>)>,
}

impl Message {
    /// True for a keep-alive (no notification at all).
    pub fn is_keep_alive(&self) -> bool {
        self.data.is_empty() && self.status_change.is_none() && self.events.is_empty()
    }
}

/// A PublishResponse (or the fault code of a failed Publish).
#[derive(Clone, Debug, Default)]
pub struct Publish {
    pub fault: u32,
    pub subscription: u32,
    pub available: Vec<u32>,
    pub more: bool,
    pub message: Message,
    pub ack_results: Vec<u32>,
}

pub(super) fn parse_message(r: &mut Reader) -> crate::codec::DResult<Message> {
    let mut m = Message { seq: r.u32()?, publish_time: r.i64()?, ..Default::default() };
    let n = r.length(3)?.unwrap_or(0);
    for _ in 0..n {
        let (ty, _, body) = r.extension_object_raw()?;
        let mut b = Reader::new(body);
        match ty.as_ns0() {
            Some(ids::DATA_CHANGE_NOTIFICATION_ENCODING) => {
                let items = b.array(5, |b| Ok((b.u32()?, b.data_value()?)))?;
                m.data.extend(items);
            }
            Some(ids::STATUS_CHANGE_NOTIFICATION_ENCODING) => m.status_change = Some(b.u32()?),
            Some(crate::events::EVENT_NOTIFICATION_LIST_ENCODING) => {
                let items = b.array(8, |b| Ok((b.u32()?, b.array(1, |b| b.variant())?)))?;
                m.events.extend(items);
            }
            _ => {}
        }
    }
    Ok(m)
}

/// Parses a PublishResponse body (or records a ServiceFault).
pub fn parse_publish(ty: u32, body: &[u8]) -> io::Result<Publish> {
    if ty != ids::PUBLISH_RESPONSE {
        return Ok(Publish { fault: service_result(body), ..Default::default() });
    }
    let mut r = Reader::new(body);
    let bad = |_| invalid("bad PublishResponse");
    skip_response_header(&mut r).map_err(bad)?;
    let subscription = r.u32().map_err(bad)?;
    let available = r.array(4, |r| r.u32()).map_err(bad)?;
    let more = r.bool().map_err(bad)?;
    let message = parse_message(&mut r).map_err(bad)?;
    let ack_results = r.array(4, |r| r.u32()).map_err(bad)?;
    Ok(Publish { fault: 0, subscription, available, more, message, ack_results })
}

impl Client {
    /// Sends `n` Read requests in a single write (pipelining), then reads the
    /// `n` responses in order.
    pub fn read_pipelined(&mut self, items: &[(NodeId, u32)], n: usize) -> io::Result<Vec<Vec<DataValue>>> {
        let mut tx = Vec::new();
        for _ in 0..n {
            self.push_request(&mut tx, ids::READ_REQUEST, |w| Self::read_body(w, items));
        }
        self.transmit(&tx)?;
        (0..n).map(|_| self.parse_read_response()).collect()
    }

    pub(super) fn read_body(w: &mut Writer, items: &[(NodeId, u32)]) {
        w.f64(0.0);
        w.u32(2);
        w.i32(items.len() as i32);
        for (id, a) in items {
            w.node_id(id);
            w.u32(*a);
            w.str(None);
            w.u16(0);
            w.str(None);
        }
    }

    pub(super) fn parse_read_response(&mut self) -> io::Result<Vec<DataValue>> {
        let (ty, body) = self.read_response()?;
        if ty != ids::READ_RESPONSE {
            return Err(invalid(&format!("Read failed: {:08X}", service_result(body))));
        }
        let mut r = Reader::new(body);
        skip_response_header(&mut r).map_err(|_| invalid("bad header"))?;
        r.array(1, |r| r.data_value()).map_err(|_| invalid("bad results"))
    }

    /// CreateSubscription: (id, revised interval, lifetime, keep-alive).
    pub fn create_subscription(
        &mut self,
        interval_ms: f64,
        lifetime: u32,
        keepalive: u32,
    ) -> io::Result<(u32, f64, u32, u32)> {
        let (ty, body) = self.call(ids::CREATE_SUBSCRIPTION_REQUEST, |w| {
            w.f64(interval_ms);
            w.u32(lifetime);
            w.u32(keepalive);
            w.u32(0);
            w.bool(true);
            w.u8(0);
        })?;
        if ty != ids::CREATE_SUBSCRIPTION_RESPONSE {
            return Err(invalid(&format!("CreateSubscription failed: {:08X}", service_result(body))));
        }
        let mut r = Reader::new(body);
        let bad = |_| invalid("bad CreateSubscription response");
        skip_response_header(&mut r).map_err(bad)?;
        Ok((r.u32().map_err(bad)?, r.f64().map_err(bad)?, r.u32().map_err(bad)?, r.u32().map_err(bad)?))
    }

    /// CreateMonitoredItems on Value attributes in Reporting mode, source and
    /// server timestamps. Returns (status, item id, revised sampling, revised queue).
    pub fn monitor(&mut self, sub: u32, items: &[MonitorSpec]) -> io::Result<Vec<(u32, u32, f64, u32)>> {
        let (ty, body) = self.call(ids::CREATE_MONITORED_ITEMS_REQUEST, |w| {
            w.u32(sub);
            w.u32(2);
            w.i32(items.len() as i32);
            for it in items {
                it.write_request(w);
            }
        })?;
        if ty != ids::CREATE_MONITORED_ITEMS_RESPONSE {
            return Err(invalid(&format!("CreateMonitoredItems failed: {:08X}", service_result(body))));
        }
        let mut r = Reader::new(body);
        let bad = |_| invalid("bad CreateMonitoredItems response");
        skip_response_header(&mut r).map_err(bad)?;
        r.array(1, |r| {
            let v = (r.u32()?, r.u32()?, r.f64()?, r.u32()?);
            r.extension_object_raw()?;
            Ok(v)
        })
        .map_err(bad)
    }

    /// Sends a Publish request (acknowledging `acks`) without waiting.
    pub fn send_publish(&mut self, acks: &[(u32, u32)]) -> io::Result<()> {
        self.send(ids::PUBLISH_REQUEST, |w| {
            w.i32(acks.len() as i32);
            for (s, q) in acks {
                w.u32(*s);
                w.u32(*q);
            }
        })
    }

    /// Reads the next response as a PublishResponse.
    pub fn receive_publish(&mut self) -> io::Result<Publish> {
        let (ty, body) = self.read_response()?;
        parse_publish(ty, body)
    }

    /// Publish and wait for the answer.
    pub fn publish(&mut self, acks: &[(u32, u32)]) -> io::Result<Publish> {
        self.send_publish(acks)?;
        self.receive_publish()
    }

    /// Republish: the NotificationMessage, or the service fault code.
    pub fn republish(&mut self, sub: u32, seq: u32) -> io::Result<Result<Message, u32>> {
        let (ty, body) = self.call(ids::REPUBLISH_REQUEST, |w| {
            w.u32(sub);
            w.u32(seq);
        })?;
        if ty != ids::REPUBLISH_RESPONSE {
            return Ok(Err(service_result(body)));
        }
        let mut r = Reader::new(body);
        skip_response_header(&mut r).map_err(|_| invalid("bad header"))?;
        parse_message(&mut r).map(Ok).map_err(|_| invalid("bad NotificationMessage"))
    }

    /// Reads attributes; returns one DataValue per (node, attribute).
    pub fn read(&mut self, items: &[(NodeId, u32)]) -> io::Result<Vec<DataValue>> {
        let mut tx = std::mem::take(&mut self.tx);
        tx.clear();
        self.push_request(&mut tx, ids::READ_REQUEST, |w| Self::read_body(w, items));
        let r = self.transmit(&tx);
        self.tx = tx;
        r?;
        self.parse_read_response()
    }

    /// Write of whole Value attributes; returns one status per item.
    pub fn write(&mut self, items: &[(NodeId, Variant)]) -> io::Result<Vec<u32>> {
        let items: Vec<_> = items.iter().map(|(id, v)| (id.clone(), None, v.clone())).collect();
        self.write_ranges(&items)
    }

    /// Write of Value attributes, each with an optional NumericRange.
    pub fn write_ranges(&mut self, items: &[(NodeId, Option<&str>, Variant)]) -> io::Result<Vec<u32>> {
        let (ty, body) = self.call(ids::WRITE_REQUEST, |w| {
            w.i32(items.len() as i32);
            for (id, range, v) in items {
                w.node_id(id);
                w.u32(13);
                w.str(*range);
                w.data_value(&DataValue::value(v.clone()));
            }
        })?;
        if ty != ids::WRITE_RESPONSE {
            return Err(invalid(&format!("Write failed: {:08X}", service_result(body))));
        }
        let mut r = Reader::new(body);
        skip_response_header(&mut r).map_err(|_| invalid("bad header"))?;
        r.array(4, |r| r.u32()).map_err(|_| invalid("bad results"))
    }

    /// HistoryRead with raw `details` (an encoded *Details structure of type
    /// `details_encoding`) on several nodes, each with its continuation
    /// point. Returns per node (status, continuation point, result type,
    /// values, modification infos).
    pub fn history_read(
        &mut self,
        details_encoding: u32,
        details: &[u8],
        ttr: u32,
        release: bool,
        nodes: &[(NodeId, Option<Vec<u8>>)],
    ) -> io::Result<Result<Vec<HistoryResult>, u32>> {
        let (ty, body) = self.call(ids::HISTORY_READ_REQUEST, |w| {
            let at = w.begin_extension_object(details_encoding);
            w.raw(details);
            w.end_extension_object(at);
            w.u32(ttr);
            w.bool(release);
            w.i32(nodes.len() as i32);
            for (id, cp) in nodes {
                w.node_id(id);
                w.str(None);
                w.u16(0);
                w.str(None);
                w.bytes(cp.as_deref());
            }
        })?;
        if ty != ids::HISTORY_READ_RESPONSE {
            return Ok(Err(service_result(body)));
        }
        let mut r = Reader::new(body);
        let bad = |_| invalid("bad HistoryRead response");
        skip_response_header(&mut r).map_err(bad)?;
        let results = r.array(12, HistoryResult::decode).map_err(bad)?;
        Ok(Ok(results))
    }

    /// HistoryUpdate with encoded details: (encoding id, body). Returns per
    /// details (status, operation results).
    pub fn history_update(&mut self, details: &[(u32, Vec<u8>)]) -> io::Result<Result<Vec<UpdateResult>, u32>> {
        let (ty, body) = self.call(ids::HISTORY_UPDATE_REQUEST, |w| {
            w.i32(details.len() as i32);
            for (enc, d) in details {
                let at = w.begin_extension_object(*enc);
                w.raw(d);
                w.end_extension_object(at);
            }
        })?;
        if ty != ids::HISTORY_UPDATE_RESPONSE {
            return Ok(Err(service_result(body)));
        }
        let mut r = Reader::new(body);
        let bad = |_| invalid("bad HistoryUpdate response");
        skip_response_header(&mut r).map_err(bad)?;
        let results = r
            .array(12, |r| {
                let code = r.u32()?;
                let ops = r.array(4, |r| r.u32())?;
                r.array(1, |r| r.diagnostic_info())?;
                Ok((code, ops))
            })
            .map_err(bad)?;
        Ok(Ok(results))
    }

    /// Forward hierarchical browse; returns (status, continuation point, target ids).
    pub fn browse(&mut self, id: &NodeId, max: u32) -> io::Result<(u32, Option<Vec<u8>>, Vec<NodeId>)> {
        let (ty, body) = self.call(ids::BROWSE_REQUEST, |w| {
            w.node_id(&NodeId::NULL);
            w.i64(0);
            w.u32(0);
            w.u32(max);
            w.i32(1);
            w.node_id(id);
            w.u32(0);
            w.node_id(&NodeId::ns0(ids::HIERARCHICAL_REFERENCES));
            w.bool(true);
            w.u32(0);
            w.u32(0x3F);
        })?;
        if ty != ids::BROWSE_RESPONSE {
            return Err(invalid(&format!("Browse failed: {:08X}", service_result(body))));
        }
        let body = body.to_vec();
        parse_browse_results(&body)
    }

    /// BrowseNext from continuation point `cp`: status, next continuation
    /// point and target NodeIds.
    pub fn browse_next(&mut self, cp: &[u8]) -> io::Result<(u32, Option<Vec<u8>>, Vec<NodeId>)> {
        let (ty, body) = self.call(ids::BROWSE_NEXT_REQUEST, |w| {
            w.bool(false);
            w.i32(1);
            w.bytes(Some(cp));
        })?;
        if ty != ids::BROWSE_NEXT_RESPONSE {
            return Err(invalid(&format!("BrowseNext failed: {:08X}", service_result(body))));
        }
        let body = body.to_vec();
        parse_browse_results(&body)
    }
}
