use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use windows::core::{BSTR, VARIANT};
use windows::Win32::Foundation::{HWND, POINT, RECT, RPC_E_CHANGED_MODE};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationInvokePattern, IUIAutomationTogglePattern, IUIAutomationTreeWalker,
    IUIAutomationValuePattern, PropertyConditionFlags_IgnoreCase, PropertyConditionFlags_None,
    ToggleState_Off, ToggleState_On, TreeScope_Descendants, TreeScope_Element,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId,
    UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId,
    UIA_CustomControlTypeId, UIA_DataGridControlTypeId, UIA_DataItemControlTypeId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_GroupControlTypeId,
    UIA_HeaderControlTypeId, UIA_HeaderItemControlTypeId, UIA_HyperlinkControlTypeId,
    UIA_InvokePatternId, UIA_IsKeyboardFocusablePropertyId, UIA_IsOffscreenPropertyId,
    UIA_ListControlTypeId, UIA_ListItemControlTypeId, UIA_MenuBarControlTypeId,
    UIA_MenuControlTypeId, UIA_MenuItemControlTypeId, UIA_NamePropertyId, UIA_PaneControlTypeId,
    UIA_ProgressBarControlTypeId, UIA_RadioButtonControlTypeId, UIA_ScrollBarControlTypeId,
    UIA_SeparatorControlTypeId, UIA_SliderControlTypeId, UIA_SpinnerControlTypeId,
    UIA_SplitButtonControlTypeId, UIA_StatusBarControlTypeId, UIA_TabControlTypeId,
    UIA_TabItemControlTypeId, UIA_TextControlTypeId, UIA_ThumbControlTypeId,
    UIA_TitleBarControlTypeId, UIA_TogglePatternId, UIA_ToolBarControlTypeId,
    UIA_TreeControlTypeId, UIA_TreeItemControlTypeId, UIA_ValuePatternId, UIA_CONTROLTYPE_ID,
};

use super::window::{find_window, get_window_rect};

const MAX_COLLECTED_NODES: usize = 500;
const MAX_TEXT_CHARS: usize = 48;

struct ComGuard(bool);
impl ComGuard {
    fn init() -> Result<Self> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr.is_ok() {
                Ok(Self(true))
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self(false))
            } else {
                Err(anyhow!("CoInitializeEx failed: {hr:?}"))
            }
        }
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HitTestInfo {
    pub control_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub rect: [i32; 4],
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetSelector {
    pub id: Option<String>,
    pub name: Option<String>,
    pub role: Option<ControlRole>,
}

impl TargetSelector {
    pub fn validate(&self) -> Result<()> {
        if self.id.is_none() && self.name.is_none() {
            bail!("target requires id or name; role alone is not a unique locator");
        }
        if self
            .id
            .iter()
            .chain(self.name.iter())
            .any(|s| s.trim().is_empty())
        {
            bail!("target id/name must not be empty");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub enum ControlRole {
    Button,
    Input,
    CheckBox,
    Radio,
    ComboBox,
    Item,
    MenuItem,
    Tab,
    Text,
    Document,
    Link,
    Slider,
    Custom,
    Pane,
    Group,
}

impl ControlRole {
    fn control_type(self) -> UIA_CONTROLTYPE_ID {
        match self {
            Self::Button => UIA_ButtonControlTypeId,
            Self::Input => UIA_EditControlTypeId,
            Self::CheckBox => UIA_CheckBoxControlTypeId,
            Self::Radio => UIA_RadioButtonControlTypeId,
            Self::ComboBox => UIA_ComboBoxControlTypeId,
            Self::Item => UIA_ListItemControlTypeId,
            Self::MenuItem => UIA_MenuItemControlTypeId,
            Self::Tab => UIA_TabItemControlTypeId,
            Self::Text => UIA_TextControlTypeId,
            Self::Document => UIA_DocumentControlTypeId,
            Self::Link => UIA_HyperlinkControlTypeId,
            Self::Slider => UIA_SliderControlTypeId,
            Self::Custom => UIA_CustomControlTypeId,
            Self::Pane => UIA_PaneControlTypeId,
            Self::Group => UIA_GroupControlTypeId,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ElementState {
    Exists,
    Visible,
    Hidden,
    Gone,
    Enabled,
    Checked,
    Unchecked,
    TextContains,
}

impl ElementState {
    pub fn validate(self, text: Option<&str>) -> Result<()> {
        if self == Self::TextContains {
            if text.is_none_or(str::is_empty) {
                bail!("text_contains requires non-empty text");
            }
        } else if text.is_some() {
            bail!("text is only valid for text_contains");
        }
        Ok(())
    }

    fn matches_absent(self) -> bool {
        matches!(self, Self::Hidden | Self::Gone)
    }
}

#[derive(Debug, Serialize)]
pub struct GuiActionError {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<HitTestInfo>,
}

impl std::fmt::Display for GuiActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for GuiActionError {}

pub fn action_error(code: &'static str, message: impl Into<String>) -> anyhow::Error {
    GuiActionError {
        code,
        message: message.into(),
        candidates: Vec::new(),
    }
    .into()
}

pub struct UiaSession {
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    root: RefCell<Option<(isize, IUIAutomationElement)>>,
    _com: ComGuard,
}

impl UiaSession {
    pub fn new() -> Result<Self> {
        let com = ComGuard::init()?;
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }?;
        let cache = unsafe {
            let cache = uia.CreateCacheRequest()?;
            cache.SetTreeScope(TreeScope_Element)?;
            for property in [
                UIA_AutomationIdPropertyId,
                UIA_NamePropertyId,
                UIA_ControlTypePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_IsKeyboardFocusablePropertyId,
            ] {
                cache.AddProperty(property)?;
            }
            cache
        };
        Ok(Self {
            uia,
            cache,
            root: RefCell::new(None),
            _com: com,
        })
    }

    pub fn invalidate(&self) {
        self.root.borrow_mut().take();
    }

    fn window_root(&self, hwnd: HWND) -> Result<IUIAutomationElement> {
        if let Some((handle, root)) = self.root.borrow().as_ref() {
            if *handle == hwnd.0 as isize
                && unsafe { root.CurrentNativeWindowHandle() }.is_ok_and(|value| value == hwnd)
            {
                return Ok(root.clone());
            }
        }
        let root = unsafe { self.uia.ElementFromHandle(hwnd)? };
        *self.root.borrow_mut() = Some((hwnd.0 as isize, root.clone()));
        Ok(root)
    }

    fn find(&self, hwnd: HWND, target: &TargetSelector) -> Result<Option<IUIAutomationElement>> {
        self.find_with_case(hwnd, target, false)
    }

    fn find_with_case(
        &self,
        hwnd: HWND,
        target: &TargetSelector,
        ignore_case: bool,
    ) -> Result<Option<IUIAutomationElement>> {
        target.validate()?;
        unsafe {
            let root = self.window_root(hwnd)?;
            let mut condition = self.uia.CreateTrueCondition()?;
            let mut properties = Vec::new();
            if let Some(id) = &target.id {
                properties.push((UIA_AutomationIdPropertyId, VARIANT::from(id.as_str())));
            }
            if let Some(name) = &target.name {
                properties.push((UIA_NamePropertyId, VARIANT::from(name.as_str())));
            }
            if let Some(role) = target.role {
                properties.push((
                    UIA_ControlTypePropertyId,
                    VARIANT::from(role.control_type().0),
                ));
            }
            for (property, value) in properties {
                let flags = if ignore_case && property != UIA_ControlTypePropertyId {
                    PropertyConditionFlags_IgnoreCase
                } else {
                    PropertyConditionFlags_None
                };
                let part = self
                    .uia
                    .CreatePropertyConditionEx(property, &value, flags)?;
                condition = self.uia.CreateAndCondition(&condition, &part)?;
            }
            let matches = root.FindAllBuildCache(TreeScope_Descendants, &condition, &self.cache)?;
            let count = matches.Length()?;
            match count {
                0 => Ok(None),
                1 => Ok(Some(matches.GetElement(0)?)),
                _ => {
                    let rect = get_window_rect(hwnd)?;
                    let mut candidates = Vec::new();
                    for i in 0..count.min(6) {
                        let el = matches.GetElement(i)?;
                        let rc = el.CachedBoundingRectangle()?;
                        candidates.push(HitTestInfo {
                            control_type: control_type_name(el.CachedControlType()?).to_string(),
                            name: truncate_str(&el.CachedName()?.to_string(), 48),
                            id: el.CachedAutomationId()?.to_string(),
                            rect: [
                                rc.left - rect[0],
                                rc.top - rect[1],
                                rc.right - rc.left,
                                rc.bottom - rc.top,
                            ],
                        });
                    }
                    Err(GuiActionError {
                        code: "ELEMENT_AMBIGUOUS",
                        message: format!(
                            "{count} controls match; refine target using id/name/role"
                        ),
                        candidates,
                    }
                    .into())
                }
            }
        }
    }

    fn require(&self, hwnd: HWND, target: &TargetSelector) -> Result<IUIAutomationElement> {
        self.find(hwnd, target)?
            .ok_or_else(|| action_error("ELEMENT_NOT_FOUND", "No control matches target"))
    }

    fn visible_rect(hwnd: HWND, el: &IUIAutomationElement) -> Result<Option<[i32; 4]>> {
        let [left, top, width, height] = get_window_rect(hwnd)?;
        let rc = unsafe { el.CurrentBoundingRectangle()? };
        let rect = [
            rc.left - left,
            rc.top - top,
            rc.right - rc.left,
            rc.bottom - rc.top,
        ];
        let offscreen = unsafe { el.CurrentIsOffscreen()?.as_bool() };
        let (visible, clipped) =
            compute_viewport_bounds(rect[0], rect[1], rect[2], rect[3], width, height, offscreen);
        Ok(visible.then_some(clipped.unwrap_or(rect)))
    }

    fn ensure_actionable(&self, hwnd: HWND, el: &IUIAutomationElement) -> Result<[i32; 4]> {
        let root = self.window_root(hwnd)?;
        let walker = unsafe { self.uia.RawViewWalker()? };
        let mut ancestor = el.clone();
        let mut belongs = false;
        for _ in 0..64 {
            if unsafe { self.uia.CompareElements(&root, &ancestor)?.as_bool() } {
                belongs = true;
                break;
            }
            match unsafe { walker.GetParentElement(&ancestor) } {
                Ok(parent) => ancestor = parent,
                Err(_) => break,
            }
        }
        if !belongs {
            return Err(action_error(
                "ELEMENT_NOT_FOUND",
                "Target no longer belongs to this window",
            ));
        }
        if !unsafe { el.CurrentIsEnabled()?.as_bool() } {
            return Err(action_error(
                "ELEMENT_DISABLED",
                "Target control is disabled",
            ));
        }
        Self::visible_rect(hwnd, el)?
            .ok_or_else(|| action_error("ELEMENT_OFFSCREEN", "Scroll target into view first"))
    }

    pub fn center(&self, hwnd: HWND, target: &TargetSelector) -> Result<(i32, i32)> {
        let el = self.require(hwnd, target)?;
        let [x, y, w, h] = self.ensure_actionable(hwnd, &el)?;
        Ok((x + w / 2, y + h / 2))
    }

    pub fn matches(
        &self,
        hwnd: HWND,
        target: &TargetSelector,
        state: ElementState,
        text: Option<&str>,
    ) -> Result<bool> {
        let Some(el) = self.find(hwnd, target)? else {
            return Ok(state.matches_absent());
        };
        unsafe {
            match state {
                ElementState::Exists => Ok(true),
                ElementState::Gone => Ok(false),
                ElementState::Visible => Ok(Self::visible_rect(hwnd, &el)?.is_some()),
                ElementState::Hidden => Ok(Self::visible_rect(hwnd, &el)?.is_none()),
                ElementState::Enabled => Ok(el.CurrentIsEnabled()?.as_bool()),
                ElementState::Checked | ElementState::Unchecked => {
                    let pattern: IUIAutomationTogglePattern =
                        el.GetCurrentPatternAs(UIA_TogglePatternId).map_err(|_| {
                            action_error(
                                "UNSUPPORTED_PATTERN",
                                "Target does not expose TogglePattern",
                            )
                        })?;
                    let expected = if state == ElementState::Checked {
                        ToggleState_On
                    } else {
                        ToggleState_Off
                    };
                    Ok(pattern.CurrentToggleState()? == expected)
                }
                ElementState::TextContains => {
                    if el.CurrentIsPassword()?.as_bool() {
                        return Err(action_error(
                            "PROTECTED_VALUE",
                            "Cannot inspect password values",
                        ));
                    }
                    let value = match el
                        .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    {
                        Ok(pattern) => pattern.CurrentValue()?.to_string(),
                        Err(_) => el.CurrentName()?.to_string(),
                    };
                    Ok(value.contains(text.unwrap_or_default()))
                }
            }
        }
    }

    pub fn fill(&self, hwnd: HWND, target: &TargetSelector, text: &str) -> Result<()> {
        let el = self.require(hwnd, target)?;
        self.ensure_actionable(hwnd, &el)?;
        unsafe {
            if el.CurrentIsPassword()?.as_bool() {
                return Err(action_error(
                    "PROTECTED_VALUE",
                    "Verified fill is unavailable for password controls; use explicit type",
                ));
            }
            let pattern: IUIAutomationValuePattern =
                el.GetCurrentPatternAs(UIA_ValuePatternId).map_err(|_| {
                    action_error(
                        "UNSUPPORTED_PATTERN",
                        "fill requires ValuePattern; use click + type for this control",
                    )
                })?;
            if pattern.CurrentIsReadOnly()?.as_bool() {
                return Err(action_error(
                    "ELEMENT_READ_ONLY",
                    "Target control is read-only",
                ));
            }
            pattern.SetValue(&BSTR::from(text))?;
            if pattern.CurrentValue()? != text {
                return Err(action_error(
                    "ASSERT_FAILED",
                    "fill was sent but the value did not match; inspect before retrying",
                ));
            }
        }
        Ok(())
    }

    pub fn set_checked(&self, hwnd: HWND, target: &TargetSelector, checked: bool) -> Result<()> {
        let el = self.require(hwnd, target)?;
        self.ensure_actionable(hwnd, &el)?;
        unsafe {
            let pattern: IUIAutomationTogglePattern =
                el.GetCurrentPatternAs(UIA_TogglePatternId).map_err(|_| {
                    action_error("UNSUPPORTED_PATTERN", "set_checked requires TogglePattern")
                })?;
            let expected = if checked {
                ToggleState_On
            } else {
                ToggleState_Off
            };
            if pattern.CurrentToggleState()? != expected {
                pattern.Toggle()?;
                if pattern.CurrentToggleState()? != expected {
                    return Err(action_error(
                        "ASSERT_FAILED",
                        "Toggle was sent but state did not match; inspect before retrying",
                    ));
                }
            }
        }
        Ok(())
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let clean: String = s
        .chars()
        .map(|c| {
            if c == '\r' || c == '\n' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let trimmed = clean.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(max_chars.saturating_sub(3)).collect();
        format!("{prefix}...")
    }
}

fn escape_attr(s: &str) -> String {
    s.replace('"', "\\\"")
}

fn estimate_tokens(s: &str) -> usize {
    let mut ascii = 0usize;
    let mut non_ascii = 0usize;
    for ch in s.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    ascii.div_ceil(4) + non_ascii.div_ceil(2) + 1
}

fn map_control_type(
    ct: UIA_CONTROLTYPE_ID,
    focusable: bool,
    has_toggle: bool,
    has_invoke: bool,
    include_unnamed: bool,
) -> Option<(&'static str, u8)> {
    if ct == UIA_EditControlTypeId {
        Some(("Input", 0))
    } else if ct == UIA_DocumentControlTypeId {
        Some(if focusable {
            ("Input", 0)
        } else {
            ("Document", 1)
        })
    } else if ct == UIA_ButtonControlTypeId || ct == UIA_SplitButtonControlTypeId {
        Some((if has_toggle { "Toggle" } else { "Button" }, 0))
    } else if ct == UIA_CheckBoxControlTypeId {
        Some(("CheckBox", 0))
    } else if ct == UIA_RadioButtonControlTypeId {
        Some(("Radio", 0))
    } else if ct == UIA_ComboBoxControlTypeId {
        Some(("ComboBox", 0))
    } else if ct == UIA_MenuItemControlTypeId {
        Some(("MenuItem", 0))
    } else if ct == UIA_HyperlinkControlTypeId {
        Some(("Link", 0))
    } else if ct == UIA_SliderControlTypeId {
        Some(("Slider", 0))
    } else if ct == UIA_SpinnerControlTypeId {
        Some(("Spinner", 0))
    } else if ct == UIA_TabItemControlTypeId {
        Some(("Tab", 1))
    } else if ct == UIA_ListItemControlTypeId {
        Some(("Item", 1))
    } else if ct == UIA_TreeItemControlTypeId {
        Some(("TreeItem", 1))
    } else if ct == UIA_DataItemControlTypeId {
        Some(("DataItem", 1))
    } else if ct == UIA_HeaderItemControlTypeId {
        Some(("HeaderItem", 1))
    } else if ct == UIA_ListControlTypeId {
        Some(("List", 1))
    } else if ct == UIA_TreeControlTypeId {
        Some(("Tree", 1))
    } else if ct == UIA_DataGridControlTypeId {
        Some(("Grid", 1))
    } else if ct == UIA_MenuControlTypeId {
        Some(("Menu", 1))
    } else if ct == UIA_TabControlTypeId {
        Some(("TabBar", 2))
    } else if ct == UIA_MenuBarControlTypeId {
        Some(("MenuBar", 2))
    } else if ct == UIA_ToolBarControlTypeId {
        Some(("ToolBar", 2))
    } else if ct == UIA_HeaderControlTypeId {
        Some(("Header", 2))
    } else if ct == UIA_StatusBarControlTypeId {
        Some(("StatusBar", 2))
    } else if ct == UIA_ProgressBarControlTypeId {
        Some(("Progress", 2))
    } else if ct == UIA_TextControlTypeId {
        Some(("Text", 3))
    } else if ct == UIA_CustomControlTypeId
        || ct == UIA_GroupControlTypeId
        || ct == UIA_PaneControlTypeId
    {
        if has_toggle {
            Some(("Toggle", 0))
        } else if has_invoke {
            Some(("Button", 0))
        } else if include_unnamed && focusable {
            Some(("Control", 1))
        } else if include_unnamed && ct == UIA_CustomControlTypeId {
            Some(("Custom", 2))
        } else {
            None
        }
    } else if include_unnamed && ct == UIA_ScrollBarControlTypeId {
        Some(("ScrollBar", 3))
    } else {
        None
    }
}

fn control_type_name(ct: UIA_CONTROLTYPE_ID) -> &'static str {
    if ct == UIA_EditControlTypeId {
        "Input"
    } else if ct == UIA_ButtonControlTypeId {
        "Button"
    } else if ct == UIA_CheckBoxControlTypeId {
        "CheckBox"
    } else if ct == UIA_RadioButtonControlTypeId {
        "Radio"
    } else if ct == UIA_ComboBoxControlTypeId {
        "ComboBox"
    } else if ct == UIA_ListItemControlTypeId {
        "Item"
    } else if ct == UIA_MenuItemControlTypeId {
        "MenuItem"
    } else if ct == UIA_TabItemControlTypeId {
        "Tab"
    } else if ct == UIA_TextControlTypeId {
        "Text"
    } else if ct == UIA_DocumentControlTypeId {
        "Document"
    } else if ct == UIA_HyperlinkControlTypeId {
        "Link"
    } else if ct == UIA_SliderControlTypeId {
        "Slider"
    } else if ct == UIA_CustomControlTypeId {
        "Custom"
    } else if ct == UIA_PaneControlTypeId {
        "Pane"
    } else if ct == UIA_GroupControlTypeId {
        "Group"
    } else {
        "Element"
    }
}

fn is_ignored_noise(ct: UIA_CONTROLTYPE_ID, auto_id: &str, include_unnamed: bool) -> bool {
    if ct == UIA_ThumbControlTypeId
        || ct == UIA_SeparatorControlTypeId
        || ct == UIA_TitleBarControlTypeId
    {
        return true;
    }
    if !include_unnamed && ct == UIA_ScrollBarControlTypeId {
        return true;
    }
    matches!(auto_id, "Minimize" | "Maximize" | "Restore" | "Close")
}

fn get_value_text(el: &IUIAutomationElement) -> Option<String> {
    unsafe {
        if el.CurrentIsPassword().ok()?.as_bool() {
            return None;
        }
        let pattern: IUIAutomationValuePattern = el.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
        let val = pattern.CurrentValue().ok()?;
        let s = val.to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

fn has_invoke_pattern(el: &IUIAutomationElement) -> bool {
    unsafe {
        el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .is_ok()
    }
}

fn get_toggle_state(el: &IUIAutomationElement) -> Option<bool> {
    unsafe {
        let pattern: IUIAutomationTogglePattern =
            el.GetCurrentPatternAs(UIA_TogglePatternId).ok()?;
        let state = pattern.CurrentToggleState().ok()?;
        Some(state == ToggleState_On)
    }
}

fn looks_like_type_name(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.is_empty() || (!trimmed.contains(' ') && trimmed.matches('.').count() >= 2)
}

fn collect_descendant_text(
    walker: &IUIAutomationTreeWalker,
    el: &IUIAutomationElement,
    depth: usize,
    out: &mut Vec<String>,
) {
    if depth > 4 || out.len() >= 3 {
        return;
    }
    let mut child_opt = unsafe { walker.GetFirstChildElement(el).ok() };
    while let Some(child) = child_opt {
        if out.len() >= 3 {
            break;
        }
        let ct = unsafe { child.CurrentControlType().unwrap_or(UIA_CONTROLTYPE_ID(0)) };
        let name = unsafe {
            child
                .CurrentName()
                .map(|b| b.to_string())
                .unwrap_or_default()
        };
        let trimmed = name.trim();
        if ct == UIA_TextControlTypeId && !trimmed.is_empty() && !looks_like_type_name(trimmed) {
            let clean = truncate_str(trimmed, 24);
            if !out.contains(&clean) {
                out.push(clean);
            }
        } else {
            collect_descendant_text(walker, &child, depth + 1, out);
        }
        child_opt = unsafe { walker.GetNextSiblingElement(&child).ok() };
    }
}

fn compute_viewport_bounds(
    rx: i32,
    ry: i32,
    w: i32,
    h: i32,
    win_w: i32,
    win_h: i32,
    is_offscreen: bool,
) -> (bool, Option<[i32; 4]>) {
    let ix0 = rx.max(0);
    let iy0 = ry.max(0);
    let ix1 = (rx + w).min(win_w);
    let iy1 = (ry + h).min(win_h);
    let intersects = ix1 > ix0 && iy1 > iy0;
    let onscreen = !is_offscreen && w > 2 && h > 2 && intersects;

    let clipped = intersects && (rx < 0 || ry < 0 || rx + w > win_w || ry + h > win_h);
    let visible_rect = if clipped {
        Some([ix0, iy0, ix1 - ix0, iy1 - iy0])
    } else {
        None
    };
    (onscreen, visible_rect)
}

#[derive(Debug, Clone)]
struct UiNode {
    visual_depth: usize,
    priority: u8,
    label: &'static str,
    auto_id: String,
    text: String,
    synth_label: String,
    toggle_state: Option<bool>,
    rect: [i32; 4],
    visible_rect: Option<[i32; 4]>,
    onscreen: bool,
    path: String,
    parent_path: String,
    line: String,
    tokens: usize,
}

struct WalkContext {
    walker: IUIAutomationTreeWalker,
    cache: IUIAutomationCacheRequest,
    elements: HashMap<String, IUIAutomationElement>,
    lookup_path: Option<String>,
    exact_found: bool,
    win_left: i32,
    win_top: i32,
    win_w: i32,
    win_h: i32,
    max_visual_depth: usize,
    max_raw_depth: usize,
    include_unnamed: bool,
    visible_only: bool,
    nodes: Vec<UiNode>,
    overflowed: usize,
    /// Keyed by parent_path so every emitted path in the entire tree is globally unique
    sibling_counts: HashMap<String, HashMap<String, usize>>,
}

impl WalkContext {
    fn next_unique_path(&mut self, parent_path: &str, seg_base: &str) -> String {
        let counts = self
            .sibling_counts
            .entry(parent_path.to_string())
            .or_default();
        let idx = counts.entry(seg_base.to_string()).or_insert(0);
        let seg = if *idx == 0 {
            seg_base.to_string()
        } else {
            format!("{seg_base}[{}]", *idx)
        };
        *idx += 1;

        if parent_path.is_empty() {
            format!("/{seg}")
        } else {
            format!("{parent_path}/{seg}")
        }
    }

    fn walk_children(
        &mut self,
        parent: &IUIAutomationElement,
        visual_depth: usize,
        raw_depth: usize,
        parent_text: &str,
        parent_path: &str,
    ) {
        if self.exact_found
            || visual_depth > self.max_visual_depth
            || raw_depth > self.max_raw_depth
        {
            return;
        }

        let mut child_opt = unsafe {
            self.walker
                .GetFirstChildElementBuildCache(parent, &self.cache)
                .ok()
        };
        while let Some(child) = child_opt {
            self.visit_element(&child, visual_depth, raw_depth, parent_text, parent_path);
            if self.exact_found {
                break;
            }
            child_opt = unsafe {
                self.walker
                    .GetNextSiblingElementBuildCache(&child, &self.cache)
                    .ok()
            };
        }
    }

    fn visit_element(
        &mut self,
        el: &IUIAutomationElement,
        visual_depth: usize,
        raw_depth: usize,
        parent_text: &str,
        parent_path: &str,
    ) {
        let ct = unsafe { el.CachedControlType().unwrap_or(UIA_CONTROLTYPE_ID(0)) };
        let auto_id = unsafe {
            el.CachedAutomationId()
                .map(|b| b.to_string())
                .unwrap_or_default()
        };
        if is_ignored_noise(ct, &auto_id, self.include_unnamed) {
            return;
        }
        let rc = unsafe { el.CachedBoundingRectangle().unwrap_or(RECT::default()) };
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let is_offscreen = unsafe { el.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(false) };
        let name = unsafe { el.CachedName().map(|b| b.to_string()).unwrap_or_default() };
        let focusable = unsafe {
            el.CachedIsKeyboardFocusable()
                .map(|b| b.as_bool())
                .unwrap_or(false)
        };

        // Never drop a subtree solely because an intermediate container has 0x0 bounds,
        // IsOffscreen=true, or an unrecognized container ControlType (e.g. Avalonia Pane/Custom/Group).
        if w <= 0 || h <= 0 {
            self.walk_children(el, visual_depth, raw_depth + 1, parent_text, parent_path);
            return;
        }

        let toggle_state = get_toggle_state(el);
        let has_invoke = if ct == UIA_CustomControlTypeId
            || ct == UIA_GroupControlTypeId
            || ct == UIA_PaneControlTypeId
        {
            has_invoke_pattern(el)
        } else {
            false
        };

        let Some((label, priority)) = map_control_type(
            ct,
            focusable,
            toggle_state.is_some(),
            has_invoke,
            self.include_unnamed,
        ) else {
            // Unlisted / transparent container: do not emit self, always recurse into children
            self.walk_children(el, visual_depth, raw_depth + 1, parent_text, parent_path);
            return;
        };

        let mut text_val = name.trim().to_string();
        if (ct == UIA_EditControlTypeId || ct == UIA_DocumentControlTypeId) && text_val.is_empty() {
            if let Some(v) = get_value_text(el) {
                text_val = v;
            }
        }

        // Deduplicate static Text child that repeats parent Button/MenuItem/Item label
        if ct == UIA_TextControlTypeId
            && (text_val.is_empty() || (!parent_text.is_empty() && text_val == parent_text))
        {
            return;
        }

        // Skip unlabeled generic layout containers (ToolBar/MenuBar/TabBar/Header/StatusBar) unless include_unnamed,
        // while always recursing into their children.
        if !self.include_unnamed
            && (ct == UIA_ToolBarControlTypeId
                || ct == UIA_MenuBarControlTypeId
                || ct == UIA_TabControlTypeId
                || ct == UIA_HeaderControlTypeId
                || ct == UIA_StatusBarControlTypeId)
            && text_val.is_empty()
            && auto_id.trim().is_empty()
        {
            self.walk_children(el, visual_depth, raw_depth + 1, parent_text, parent_path);
            return;
        }

        let rx = rc.left - self.win_left;
        let ry = rc.top - self.win_top;
        let (onscreen, visible_rect) =
            compute_viewport_bounds(rx, ry, w, h, self.win_w, self.win_h, is_offscreen);

        if self.visible_only && !onscreen {
            self.walk_children(el, visual_depth, raw_depth + 1, parent_text, parent_path);
            return;
        }

        if is_offscreen && priority == 3 {
            return;
        }

        let mut synth_label = String::new();
        if (ct == UIA_ListItemControlTypeId
            || ct == UIA_TreeItemControlTypeId
            || ct == UIA_DataItemControlTypeId
            || ct == UIA_TabItemControlTypeId)
            && looks_like_type_name(&text_val)
        {
            let mut parts = Vec::new();
            collect_descendant_text(&self.walker, el, 1, &mut parts);
            if !parts.is_empty() {
                synth_label = parts.join(" ");
            }
        }

        let clean_id = truncate_str(&auto_id, 28);
        let seg_base = if !clean_id.is_empty() {
            clean_id.clone()
        } else {
            label.to_string()
        };
        let node_path = self.next_unique_path(parent_path, &seg_base);

        if self.nodes.len() >= MAX_COLLECTED_NODES {
            self.overflowed += 1;
            return;
        }

        let line = format_node_line(
            visual_depth,
            label,
            &clean_id,
            &text_val,
            &synth_label,
            toggle_state,
            [rx, ry, w, h],
            visible_rect,
            onscreen,
        );
        let tokens = estimate_tokens(&line);

        if let Some(query) = &self.lookup_path {
            self.exact_found = node_path.eq_ignore_ascii_case(query);
            self.elements.insert(node_path.clone(), el.clone());
        }
        self.nodes.push(UiNode {
            visual_depth,
            priority,
            label,
            auto_id: clean_id,
            text: text_val.clone(),
            synth_label,
            toggle_state,
            rect: [rx, ry, w, h],
            visible_rect,
            onscreen,
            path: node_path.clone(),
            parent_path: parent_path.to_string(),
            line,
            tokens,
        });

        self.walk_children(el, visual_depth + 1, raw_depth + 1, &text_val, &node_path);
    }
}

#[allow(clippy::too_many_arguments)]
fn format_node_line(
    visual_depth: usize,
    label: &str,
    auto_id: &str,
    text_val: &str,
    synth_label: &str,
    toggle_state: Option<bool>,
    rect: [i32; 4],
    visible_rect: Option<[i32; 4]>,
    onscreen: bool,
) -> String {
    let indent = "  ".repeat(visual_depth.saturating_sub(1));
    let bullet = if visual_depth <= 1 { "-" } else { "*" };

    let mut parts = vec![format!("{indent}{bullet} [{label}]")];
    if !auto_id.is_empty() {
        parts.push(format!("id=\"{}\"", escape_attr(auto_id)));
    }
    if !text_val.is_empty() || label == "Input" {
        parts.push(format!(
            "text=\"{}\"",
            escape_attr(&truncate_str(text_val, MAX_TEXT_CHARS))
        ));
    }
    if !synth_label.is_empty() {
        parts.push(format!(
            "label=\"{}\"",
            escape_attr(&truncate_str(synth_label, MAX_TEXT_CHARS))
        ));
    }
    if let Some(on) = toggle_state {
        parts.push(format!("state={}", if on { "on" } else { "off" }));
    }
    parts.push(format!(
        "rect=[{}, {}, {}, {}]",
        rect[0], rect[1], rect[2], rect[3]
    ));
    if let Some(vr) = visible_rect {
        parts.push(format!(
            "visible_rect=[{}, {}, {}, {}]",
            vr[0], vr[1], vr[2], vr[3]
        ));
    }
    if !onscreen {
        parts.push("onscreen=false".to_string());
    }
    parts.join(" ")
}

fn render_with_budget(
    header: &str,
    nodes: &[UiNode],
    overflowed: usize,
    budget_tokens: usize,
) -> String {
    if nodes.is_empty() {
        return format!(
            "{header}\n- (No matching UIA controls found; try include_unnamed=true or gui_capture)"
        );
    }

    let header_tokens = estimate_tokens(header) + 14;
    let available = budget_tokens.saturating_sub(header_tokens).max(40);

    // P0-2: Interactive controls first when selecting which nodes fit inside budget
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    order.sort_by_key(|&i| (nodes[i].priority, i));

    let mut selected = vec![false; nodes.len()];
    let mut used_tokens = 0usize;
    let mut selected_count = 0usize;

    for idx in order {
        let t = nodes[idx].tokens;
        if selected_count == 0 || used_tokens + t <= available {
            selected[idx] = true;
            used_tokens += t;
            selected_count += 1;
        }
    }

    let mut lines = Vec::with_capacity(selected_count + 2);
    lines.push(header.to_string());

    // Count how many total descendants each parent_path has so we only suggest real expandable containers
    let mut child_counts: HashMap<&str, usize> = HashMap::new();
    for node in nodes {
        if !node.parent_path.is_empty() {
            *child_counts.entry(node.parent_path.as_str()).or_insert(0) += 1;
        }
    }
    let valid_paths: HashSet<&str> = nodes.iter().map(|n| n.path.as_str()).collect();

    let mut expandable_hint: Option<String> = None;
    for (idx, node) in nodes.iter().enumerate() {
        if selected[idx] {
            lines.push(node.line.clone());
        } else if expandable_hint.is_none() && !node.parent_path.is_empty() {
            let p = node.parent_path.as_str();
            if valid_paths.contains(p) && child_counts.get(p).copied().unwrap_or(0) >= 2 {
                expandable_hint = Some(p.to_string());
            }
        }
    }

    let omitted = (nodes.len() - selected_count) + overflowed;
    if omitted > 0 {
        let next_budget = (budget_tokens.saturating_mul(2)).clamp(2000, 8000);
        let footer = match expandable_hint {
            Some(p) => format!(
                "... {omitted} nodes omitted (set budget={next_budget} or inspect path=\"{}\" to expand)",
                escape_attr(&p)
            ),
            None => format!("... {omitted} nodes omitted (set budget={next_budget} to expand)"),
        };
        lines.push(footer);
    }

    lines.join("\n")
}

fn find_path_index(nodes: &[UiNode], path_query: &str) -> Result<usize> {
    let q = path_query.trim();
    let q_norm = if q.starts_with('/') {
        q.to_string()
    } else {
        format!("/{q}")
    };

    if let Some(idx) = nodes
        .iter()
        .position(|n| n.path.eq_ignore_ascii_case(&q_norm))
    {
        return Ok(idx);
    }
    let suffix = q_norm.to_lowercase();
    let matches: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter_map(|(idx, n)| {
            (n.auto_id.eq_ignore_ascii_case(q) || n.path.to_lowercase().ends_with(&suffix))
                .then_some(idx)
        })
        .collect();
    if matches.len() > 1 {
        return Err(action_error(
            "ELEMENT_AMBIGUOUS",
            format!(
                "Path '{}' matches multiple controls; use a full path: {}",
                path_query,
                matches
                    .iter()
                    .take(6)
                    .map(|&idx| nodes[idx].path.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    let target_idx = matches.first().copied();

    let Some(idx) = target_idx else {
        let available: Vec<String> = nodes
            .iter()
            .filter(|n| n.visual_depth <= 2)
            .take(12)
            .map(|n| n.path.clone())
            .collect();
        bail!(
            "Subtree path '{}' not found. Top paths: [{}]",
            path_query,
            available.join(", ")
        );
    };

    Ok(idx)
}

fn filter_subtree(nodes: Vec<UiNode>, path_query: &str) -> Result<(Vec<UiNode>, String)> {
    let idx = find_path_index(&nodes, path_query)?;
    let root = &nodes[idx];
    let prefix = format!("{}/", root.path);
    let base_depth = root.visual_depth;
    let matched_path = root.path.clone();

    let sub: Vec<UiNode> = nodes
        .into_iter()
        .filter(|n| n.path == matched_path || n.path.starts_with(&prefix))
        .map(|mut n| {
            let rel_depth = (n.visual_depth.saturating_sub(base_depth)) + 1;
            n.visual_depth = rel_depth;
            n.line = format_node_line(
                rel_depth,
                n.label,
                &n.auto_id,
                &n.text,
                &n.synth_label,
                n.toggle_state,
                n.rect,
                n.visible_rect,
                n.onscreen,
            );
            n.tokens = estimate_tokens(&n.line);
            n
        })
        .collect();

    Ok((sub, matched_path))
}

fn collect_window_tree(
    session: &UiaSession,
    hwnd: HWND,
    win_rect: [i32; 4],
    max_depth: usize,
    include_unnamed: bool,
    visible_only: bool,
    lookup_path: Option<&str>,
) -> Result<(Vec<UiNode>, usize, HashMap<String, IUIAutomationElement>)> {
    let uia = &session.uia;
    let root = session.window_root(hwnd)?;
    let walker =
        unsafe { uia.ControlViewWalker() }.map_err(|e| anyhow!("ControlViewWalker failed: {e}"))?;

    let depth = max_depth.clamp(1, 14);
    let mut ctx = WalkContext {
        walker,
        cache: session.cache.clone(),
        elements: HashMap::new(),
        lookup_path: lookup_path.map(|p| format!("/{}", p.trim().trim_start_matches('/'))),
        exact_found: false,
        win_left: win_rect[0],
        win_top: win_rect[1],
        win_w: win_rect[2],
        win_h: win_rect[3],
        max_visual_depth: depth,
        max_raw_depth: (depth + 16).min(36),
        include_unnamed,
        visible_only,
        nodes: Vec::new(),
        overflowed: 0,
        sibling_counts: HashMap::new(),
    };

    ctx.walk_children(&root, 1, 1, "", "");
    Ok((ctx.nodes, ctx.overflowed, ctx.elements))
}

pub fn inspect_window(
    window_title: &str,
    max_depth: usize,
    budget: usize,
    path: Option<&str>,
    include_unnamed: bool,
    visible_only: bool,
) -> Result<String> {
    let info = find_window(window_title)?;
    let hwnd = HWND(info.hwnd_raw as *mut _);

    let effective_depth = if path.is_some() {
        (max_depth + 4).min(14)
    } else {
        max_depth
    };
    let session = UiaSession::new()?;
    let (collected, overflowed, _) = collect_window_tree(
        &session,
        hwnd,
        info.rect,
        effective_depth,
        include_unnamed,
        visible_only,
        None,
    )?;

    let (nodes, path_suffix) = if let Some(p) = path.map(str::trim).filter(|s| !s.is_empty()) {
        let (sub, matched) = filter_subtree(collected, p)?;
        (sub, format!(", Path: \"{}\"", escape_attr(&matched)))
    } else {
        (collected, String::new())
    };

    let header = format!(
        "[Window: {}x{}, Title: \"{}\"{}]",
        info.rect[2],
        info.rect[3],
        escape_attr(&truncate_str(&info.title, 60)),
        path_suffix
    );

    let clamped_budget = budget.clamp(100, 8000);
    Ok(render_with_budget(
        &header,
        &nodes,
        overflowed,
        clamped_budget,
    ))
}

impl UiaSession {
    pub fn path_center(&self, hwnd: HWND, element_path: &str) -> Result<(i32, i32)> {
        let query = element_path.trim();
        if !query.contains('/') {
            let target = TargetSelector {
                id: Some(query.into()),
                name: None,
                role: None,
            };
            if let Some(el) = self.find_with_case(hwnd, &target, true)? {
                let [x, y, w, h] = self.ensure_actionable(hwnd, &el)?;
                return Ok((x + w / 2, y + h / 2));
            }
        }
        let (nodes, overflowed, elements) = collect_window_tree(
            self,
            hwnd,
            get_window_rect(hwnd)?,
            10,
            true,
            false,
            Some(query),
        )?;
        let idx = find_path_index(&nodes, query)?;
        let path = &nodes[idx].path;
        if overflowed > 0
            && !path.eq_ignore_ascii_case(&format!("/{}", query.trim_start_matches('/')))
        {
            return Err(action_error(
                "ELEMENT_AMBIGUOUS",
                "Tree was truncated; use an exact full path or target selector",
            ));
        }
        let el = &elements[path];
        // Snapshot bounds are only for inspection; pointer actions always re-read live geometry.
        let [x, y, w, h] = self.ensure_actionable(hwnd, el)?;
        Ok((x + w / 2, y + h / 2))
    }

    pub fn hit_test(&self, sx: i32, sy: i32, win_left: i32, win_top: i32) -> Option<HitTestInfo> {
        unsafe {
            let el = self
                .uia
                .ElementFromPointBuildCache(POINT { x: sx, y: sy }, &self.cache)
                .ok()?;
            let rc = el.CachedBoundingRectangle().ok()?;
            Some(HitTestInfo {
                control_type: control_type_name(el.CachedControlType().ok()?).to_string(),
                name: truncate_str(&el.CachedName().ok()?.to_string(), 48),
                id: truncate_str(&el.CachedAutomationId().ok()?.to_string(), 28),
                rect: [
                    rc.left - win_left,
                    rc.top - win_top,
                    rc.right - rc.left,
                    rc.bottom - rc.top,
                ],
            })
        }
    }
}

/// Attempt to set text directly on the currently focused UIA element via ValuePattern.
/// Returns `Ok(true)` if ValuePattern was used, `Ok(false)` if not applicable.
pub fn try_set_focused_value(text: &str, force: bool) -> Result<bool> {
    let _com = ComGuard::init()?;
    let uia: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| anyhow!("Failed to create CUIAutomation: {e}"))?;
    let focused = match unsafe { uia.GetFocusedElement() } {
        Ok(el) => el,
        Err(_) if !force => return Ok(false),
        Err(e) => bail!("GetFocusedElement failed: {e}"),
    };

    let pattern: IUIAutomationValuePattern =
        match unsafe { focused.GetCurrentPatternAs(UIA_ValuePatternId) } {
            Ok(p) => p,
            Err(_) if !force => return Ok(false),
            Err(e) => bail!("Focused element does not support UIA ValuePattern: {e}"),
        };

    let read_only = unsafe {
        pattern
            .CurrentIsReadOnly()
            .map(|b| b.as_bool())
            .unwrap_or(false)
    };
    if read_only {
        if force {
            bail!("Focused element ValuePattern is read-only");
        }
        return Ok(false);
    }

    if !force {
        // In auto mode, only replace directly via SetValue if empty (so appending at cursor preserves existing text)
        let existing = unsafe {
            pattern
                .CurrentValue()
                .map(|b| b.to_string())
                .unwrap_or_default()
        };
        if !existing.is_empty() {
            return Ok(false);
        }
    }

    let bstr = BSTR::from(text);
    unsafe { pattern.SetValue(&bstr) }.map_err(|e| anyhow!("ValuePattern.SetValue failed: {e}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_node(
        depth: usize,
        priority: u8,
        label: &'static str,
        text: &str,
        path: &str,
        parent: &str,
    ) -> UiNode {
        let line = format_node_line(
            depth,
            label,
            "",
            text,
            "",
            None,
            [10, 20, 100, 30],
            None,
            true,
        );
        let tokens = estimate_tokens(&line);
        UiNode {
            visual_depth: depth,
            priority,
            label,
            auto_id: String::new(),
            text: text.to_string(),
            synth_label: String::new(),
            toggle_state: None,
            rect: [10, 20, 100, 30],
            visible_rect: None,
            onscreen: true,
            path: path.to_string(),
            parent_path: parent.to_string(),
            line,
            tokens,
        }
    }

    #[test]
    fn test_selector_and_condition_validation() {
        assert!(
            serde_json::from_str::<TargetSelector>(r#"{"name":"Save","role":"Bogus"}"#).is_err()
        );
        let target: TargetSelector =
            serde_json::from_str(r#"{"id":"full-id","name":"Save","role":"Button"}"#).unwrap();
        target.validate().unwrap();
        assert_eq!(target.role.unwrap().control_type(), UIA_ButtonControlTypeId);
        assert!(ElementState::Hidden.matches_absent());
        assert!(ElementState::Gone.matches_absent());
        for state in [
            ElementState::Exists,
            ElementState::Visible,
            ElementState::Enabled,
            ElementState::Checked,
            ElementState::Unchecked,
            ElementState::TextContains,
        ] {
            assert!(!state.matches_absent());
        }
        assert!(ElementState::TextContains.validate(Some("Saved")).is_ok());
        assert!(ElementState::TextContains.validate(Some("")).is_err());
        assert!(ElementState::Visible.validate(Some("unexpected")).is_err());
    }

    #[test]
    fn test_interactive_priority_and_no_bogus_leaf_path_hint() {
        let nodes = vec![
            mk_node(1, 3, "Text", "Static label 1", "/Text", ""),
            mk_node(1, 3, "Text", "Static label 2", "/Text[1]", ""),
            mk_node(1, 3, "Text", "Static label 3", "/Text[2]", ""),
            mk_node(1, 0, "Button", "Save", "/Button", ""),
            mk_node(1, 0, "Input", "Editor", "/Input", ""),
        ];
        let out = render_with_budget("[Window: 800x600, Title: \"Test\"]", &nodes, 0, 55);
        assert!(out.contains("[Button] text=\"Save\""));
        assert!(out.contains("[Input] text=\"Editor\""));
        // Leaf /Text nodes at root have no parent container: footer must NOT emit a bogus leaf path
        assert!(!out.contains("inspect path=\"/Text"));
        assert!(out.contains("nodes omitted (set budget="));
    }

    #[test]
    fn path_matching_preserves_exact_priority_and_rejects_ambiguous_suffixes() {
        let nodes = vec![
            mk_node(2, 0, "Button", "Save", "/Panel/Save", "/Panel"),
            mk_node(2, 0, "Button", "Save", "/Other/Save", "/Other"),
        ];
        assert_eq!(find_path_index(&nodes, "/panel/save").unwrap(), 0);
        let error = find_path_index(&nodes, "Save").unwrap_err();
        assert_eq!(
            error.downcast_ref::<GuiActionError>().unwrap().code,
            "ELEMENT_AMBIGUOUS"
        );
        assert!(find_path_index(&nodes, "Missing").is_err());
        let mut nodes = nodes;
        nodes.push(mk_node(1, 0, "Button", "Save", "/Save", ""));
        assert_eq!(find_path_index(&nodes, "Save").unwrap(), 2);
        let (subtree, path) = filter_subtree(nodes, "/Other/Save").unwrap();
        assert_eq!(path, "/Other/Save");
        assert_eq!(subtree.len(), 1);
        assert_eq!(subtree[0].visual_depth, 1);
    }

    #[test]
    fn test_out_of_viewport_marks_onscreen_false() {
        let (onscreen, vr) = compute_viewport_bounds(242, 4478, 2077, 74, 2880, 1704, false);
        assert!(!onscreen);
        assert!(vr.is_none());

        let (onscreen_clip, vr_clip) =
            compute_viewport_bounds(100, 1650, 200, 100, 2880, 1704, false);
        assert!(onscreen_clip);
        assert_eq!(vr_clip, Some([100, 1650, 200, 54]));
    }

    #[test]
    fn test_degenerate_rect_marks_onscreen_false() {
        let line = format_node_line(
            2,
            "Tab",
            "Tab1",
            "Hello",
            "",
            None,
            [182, 18, 2, 64],
            None,
            false,
        );
        assert!(line.ends_with("onscreen=false"));
    }
}
