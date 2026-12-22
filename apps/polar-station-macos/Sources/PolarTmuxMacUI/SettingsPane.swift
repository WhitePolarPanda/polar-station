import PolarTmuxHostClient
import SwiftUI

/// One narrow Settings column. Editors keep their original domain owners.
public struct SettingsPane: View {
    @ObservedObject private var navigation: SettingsNavigation
    @State private var remoteHostScrollRow: String?
    private var rememberedHostRow: Binding<String?> {
        Binding(get:{ remoteHostScrollRow }, set:{ if let row = $0 { remoteHostScrollRow = row } })
    }
    private let content: (SettingsNavigation.Route) -> AnyView
    public init(navigation: SettingsNavigation, content: @escaping (SettingsNavigation.Route) -> AnyView) {
        self.navigation = navigation; self.content = content
    }
    public var body: some View {
        VStack(spacing:0) {
            if let state = navigation.state {
                HStack {
                    if state.route.page == "remote_host" {
                        Button { navigation.open(.init(page: "home")) } label: {
                            Label("Settings", systemImage: "chevron.left")
                        }
                        Text("Setup & diagnostics").font(.headline)
                    } else if state.can_back {
                        Button(action:navigation.back) {
                            if state.route.page == "add_host" { Label(state.back_label, systemImage:"chevron.left") }
                            else if !state.scopes.isEmpty && state.back_label == "Back to Settings" {
                                Label("Settings", systemImage:"chevron.left")
                            } else { Image(systemName:"chevron.left") }
                        }.help(state.back_label).accessibilityLabel(state.back_label)
                    }
                    if !["add_host", "remote_host"].contains(state.route.page) { Text(state.title).font(.headline) }
                    Spacer(minLength:0)
                }.padding(12)
                Divider()
                if !state.scopes.isEmpty {
                    Picker("Machine scope",selection:Binding(get:{state.route.page == "remote_host" || state.route.remote == true},set:{navigation.open(.init(page:"setup",remote:$0))})) {
                        ForEach(state.scopes) { scope in Text(scope.title).tag(scope.route.remote ?? false) }
                    }.pickerStyle(.segmented).padding(.horizontal,12)
                }
                if state.is_directory && state.route.page != "voice" {
                    let add = state.entries.first { $0.route.page == "add_host" }
                    ScrollView {
                        VStack(spacing:0) {
                            if let add, let group = add.group {
                                remoteHostsHeading(group, add:add)
                                    .id(add.id)
                            }
                            ForEach(state.entries.filter { !["add_host","host_transfer"].contains($0.route.page) }) { entry in
                                if let group = entry.group, group != add?.group,
                                   state.entries.first(where: { $0.group == group })?.id == entry.id {
                                    Text(group).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                                        .frame(maxWidth:.infinity,alignment:.leading).padding(.horizontal,12).padding(.top,12)
                                }
                                Button { navigation.navigate(entry.route) } label: {
                                    HStack(alignment:.top,spacing:10) {
                                        Image(systemName:entry.symbol).frame(width:20)
                                        VStack(alignment:.leading,spacing:4) {
                                            Text(entry.title).font(.headline)
                                            if !entry.subtitle.isEmpty { Text(entry.subtitle).font(.caption).foregroundStyle(.secondary) }
                                        }.frame(maxWidth:.infinity,alignment:.leading)
                                        Image(systemName:"chevron.right").foregroundStyle(.secondary)
                                    }.padding(12).contentShape(Rectangle())
                                }.buttonStyle(.plain)
                                    .accessibilityLabel(entry.title)
                                    .help(entry.subtitle)
                                Divider().padding(.horizontal,12)
                            }
                            if let message = state.empty_message {
                                Text(message).foregroundStyle(.secondary)
                                    .frame(maxWidth:.infinity,alignment:.leading).padding(12)
                            }
                            let actions = state.entries.filter { $0.route.page == "host_transfer" }
                            if !actions.isEmpty {
                                HStack {
                                    ForEach(actions) { entry in Button(entry.title) { navigation.navigate(entry.route) } }
                                }.padding(12)
                            }
                        }.scrollTargetLayout()
                    }.scrollPosition(id:add == nil ? .constant(nil) : rememberedHostRow, anchor:.top)
                } else {
                    content(state.route).frame(maxWidth:.infinity,maxHeight:.infinity)
                }
            }
        }.frame(maxWidth:.infinity,maxHeight:.infinity)
    }

    private func remoteHostsHeading(_ title: String, add: SettingsNavigation.Entry) -> some View {
        let label = Text(title).font(.headline).fixedSize(horizontal:true, vertical:false)
        let action = Button {
            navigation.navigate(add.route)
        } label: {
            Label(add.title,systemImage:add.symbol).fixedSize(horizontal:true, vertical:false)
        }.buttonStyle(.borderedProminent)
        return ViewThatFits(in:.horizontal) {
            HStack { label; Spacer(minLength:8); action }
            VStack(alignment:.leading,spacing:8) { label; action }
        }
        .frame(maxWidth:.infinity,alignment:.leading)
        .padding(12)
    }

}
